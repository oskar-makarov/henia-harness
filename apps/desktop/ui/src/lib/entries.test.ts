// Every command the core accepts has a way in from the interface. Making the interface
// lighter hides controls until they matter; this keeps it from hiding a feature for good.
import { readFileSync, readdirSync, statSync } from 'node:fs';
import { join } from 'node:path';
import { describe, expect, it } from 'vitest';

const SRC = join(import.meta.dirname, '..');
const BINDINGS = join(SRC, '../../../../crates/henia-protocol/bindings/Command.ts');

/** Commands the interface of Henia does not send itself, and why. */
const ELSEWHERE: Record<string, string> = {
  GetSpaceSessionEvents: 'sent by the page of a workspace, inside its own runtime',
  OpenSpaceTerminal: 'sent by the page of a workspace, inside its own runtime',
  ResizeSpaceTerminal: 'sent by the page of a workspace, inside its own runtime',
  WriteSpaceTerminal: 'sent by the page of a workspace, inside its own runtime',
  ListModels: 'older clients; the interface reads GetModelCatalog and RefreshModels',
};

function sources(dir: string): string[] {
  return readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) return name === 'e2e' ? [] : sources(path);
    return /\.tsx?$/.test(name) && !/\.test\./.test(name) && !/mock/i.test(name) ? [path] : [];
  });
}

describe('ways in', () => {
  it('every core command is sent from the interface, or is listed with the reason it is not', () => {
    const commands = [...new Set([...readFileSync(BINDINGS, 'utf8').matchAll(/"type": "(\w+)"/g)].map((m) => m[1]))];
    const code = sources(SRC).map((f) => readFileSync(f, 'utf8')).join('\n');
    const unreachable = commands.filter((c) => !ELSEWHERE[c] && !code.includes(`'${c}'`) && !code.includes(`"${c}"`));
    expect(commands.length).toBeGreaterThan(200);
    expect(unreachable).toEqual([]);
  });
});
