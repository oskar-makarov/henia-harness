import type { Skill } from '@protocol/Skill';
import type { AppCommand } from './commands';
import { t } from '../i18n';

/** Stable slash names and exact skill identities, including duplicate plugin names. Copies of
 *  one skill (same name and description, e.g. synced to both ~/.agents and ~/.claude, or an
 *  older plugin version) show once: the first, which the core lists by priority. */
export function skillCommands(skills: Skill[], activate: (skill: Skill, arg: string) => void, reserved: string[] = []): AppCommand[] {
  const used = new Set(['skills', ...reserved]);
  const copies = new Set<string>();
  return skills.filter((s) => {
    if (!s.enabled) return false;
    const key = `${s.name}\n${s.description.trim()}`;
    if (copies.has(key)) return false;
    copies.add(key);
    return true;
  }).map((s) => {
    const base = s.name.replace(/[^\p{L}\p{N}_.:-]+/gu, '-');
    let slash = base;
    for (let i = 2; used.has(slash); i++) slash = `${base}-${i}`;
    used.add(slash);
    return {
      id: `skill:${s.id}`, title: () => s.name, group: 'skills', icon: 'layers', slash,
      slashArgs: () => t('cmd.skillArg'), hint: () => s.imported_from ? `${s.imported_from}: ${s.description}` : s.description,
      keywords: () => `${s.description} ${s.imported_from ?? ''} ${s.path}`,
      run: (arg: string) => activate(s, arg),
    };
  });
}

export function skillRequest(skill: Skill, arg: string): string {
  const path = /[\\/]SKILL\.md$/.test(skill.path) ? skill.path : `${skill.path}/SKILL.md`;
  return `${t('cmd.useSkill', { name: skill.name })}\n\n<selected-skill>\n${JSON.stringify({ id: skill.id, path })}\nLoad this exact skill with henia_load_skill using its id, or read the specified SKILL.md if that tool is unavailable. Follow its instructions for this request.\n</selected-skill>${arg ? `\n\n${arg}` : ''}`;
}
