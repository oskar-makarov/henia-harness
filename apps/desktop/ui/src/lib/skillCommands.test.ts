import { describe, expect, it } from 'vitest';
import type { Skill } from '@protocol/Skill';
import { parseSlash } from './commands';
import { skillCommands, skillRequest } from './skillCommands';

const skill = (id: string, name = 'pdf', enabled = true, description = `PDF files ${id}`): Skill => ({
  id, name, enabled, description, path: `/skills/${id}`, source: 'external',
  tokens: 100, files: 0, imported_from: 'codex',
});

describe('skill slash commands', () => {
  it('shows copies of one skill once, the first listed', () => {
    const commands = skillCommands([skill('agents', 'docx', true, 'Word'), skill('claude', 'docx', true, 'Word'), skill('other', 'docx', true, 'Other')], () => undefined);
    expect(commands.map((c) => [c.slash, c.id])).toEqual([['docx', 'skill:agents'], ['docx-2', 'skill:other']]);
  });

  it('selects the exact plugin skill when names collide and omits disabled skills', () => {
    let selected: string | undefined;
    const commands = skillCommands([skill('a'), skill('b'), skill('off', 'off', false), skill('c', 'skills')], (s) => { selected = s.id; });
    expect(commands.map((c) => c.slash)).toEqual(['pdf', 'pdf-2', 'skills-2']);
    commands[1].run?.('task');
    expect(selected).toBe('b');
    expect(skillRequest(skill('b'), 'task')).toContain('"id":"b"');
    expect(skillRequest(skill('b'), 'task')).toContain('/skills/b/SKILL.md');
    expect(skillRequest(skill('b'), 'task')).toContain('henia_load_skill');
  });

  it('accepts skill names outside the Latin alphabet', () => {
    const commands = skillCommands([skill('a', 'дизайн')], () => undefined);
    expect(parseSlash(`/${commands[0].slash} задача`)).toEqual({ name: 'дизайн', arg: 'задача' });
  });

  it('keeps built-in slash commands available when a skill has the same name', () => {
    expect(skillCommands([skill('a', 'new')], () => undefined, ['new'])[0].slash).toBe('new-2');
  });
});
