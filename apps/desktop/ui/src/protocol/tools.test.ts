import { describe, expect, it } from 'vitest';
import type { ToolCallKind } from '@protocol/ToolCallKind';
import type { ToolResult } from '@protocol/ToolResult';
import { describeAgentCall, toolLine } from './tools';

const line = (name: string, args: unknown, title: string | null = null, kind: ToolCallKind | null = null, result: ToolResult | null = null) => {
  const json = JSON.stringify(args);
  const { verb, text, full, code } = toolLine({ name, arguments: json, ...describeAgentCall(name, json, title, kind), result });
  return { verb, text, full, code };
};

describe('one line of the feed, whichever CLI made the call', () => {
  it('Claude Code: its description, live and from the history alike', () => {
    const args = { command: 'cargo test\necho done', description: 'Run the tests' };
    const said = { verb: null, text: 'Run the tests', full: args.command, code: false };
    expect(line('Terminal', args, 'cargo test', 'execute')).toEqual(said);
    expect(line('Terminal', args)).toEqual(said);
    expect(line('Read File', { file_path: 'C:\\dev\\app\\src\\main.rs', offset: 10, limit: 5 }, 'Read src/main.rs (10 - 14)', 'read')).toMatchObject({ verb: 'tool.kind.read', text: 'main.rs 10-14' });
    expect(line('Edit', { file_path: '/a/b.ts', old_string: 'x', new_string: 'y' })).toMatchObject({ verb: 'tool.kind.edit', text: 'b.ts', full: '/a/b.ts' });
  });

  it('never shows a placeholder as if it were the work', () => {
    expect(line('Terminal', {}, 'Terminal', 'execute')).toMatchObject({ verb: 'tool.kind.run', text: '' });
    expect(line('Read File', {}, 'Read File', 'read')).toMatchObject({ verb: 'tool.kind.read', text: '' });
  });

  it('Codex: the command without the shell around it, the file from the result', () => {
    const shell = '"C:\\WINDOWS\\System32\\WindowsPowerShell\\v1.0\\powershell.exe" -Command "npm test"';
    expect(line('exec_command', { command: shell, cwd: 'C:\\dev' }, shell, 'execute')).toEqual({ verb: 'tool.kind.run', text: 'npm test', full: 'npm test', code: true });
    expect(line('exec_command', { command: ['bash', '-lc', 'ls -la'] })).toMatchObject({ text: 'ls -la' });
    expect(line('Editing files', {}, 'Editing files', 'edit', { kind: 'diff', path: 'src/a.rs', diff: '' })).toMatchObject({ verb: 'tool.kind.edit', text: 'a.rs' });
    expect(line('mcp.playwright.browser_tabs', { server: 'playwright', tool: 'browser_tabs', arguments: { action: 'list' } })).toMatchObject({ verb: 'playwright', text: 'browser tabs · list' });
  });

  it('other CLIs: their own names of the fields', () => {
    expect(line('run_shell_command', { command: 'make', description: 'Build it' }, 'make', 'execute')).toMatchObject({ verb: null, text: 'Build it' });
    expect(line('read', { filePath: '/x/y.go' }, 'x/y.go', 'read')).toMatchObject({ verb: 'tool.kind.read', text: 'y.go' });
    expect(line('mcp__memory__memory_save', { content: 'A fact' })).toMatchObject({ verb: 'memory', text: 'memory save · A fact' });
    expect(line('Compact', {})).toMatchObject({ verb: null, text: 'Compact' });
  });

  it('a tool of a connector keeps its own name, whatever its arguments look like', () => {
    expect(line('mcp__fs__delete_file', { path: '/x/a.ts' })).toMatchObject({ verb: 'fs', text: 'delete file · /x/a.ts' });
    expect(line('mcp__fs__write', { path: '/x/a.ts', content: 'x' })).toMatchObject({ verb: 'fs', text: 'write · /x/a.ts' });
    expect(line('mcp__ssh__run', { command: 'reboot' })).toMatchObject({ verb: 'ssh', text: 'run · reboot' });
    expect(describeAgentCall('mcp__fs__delete_file', '{"path":"/x"}', null, null).view).toBe('mcp');
  });

  it('shows no ids and no underscores', () => {
    expect(line('child_sessions', { action: 'send', session_id: 'abc', text: 'Go on' })).toMatchObject({ verb: 'child sessions', text: 'send' });
    expect(line('Guardian', { reviewId: 'r-1', threadId: 't-1', startedAtMs: 1 })).toMatchObject({ verb: null, text: 'Guardian' });
  });

  it("Henia's own tools stay as they were named", () => {
    expect(line('shell', { command: 'cargo test' })).toMatchObject({ verb: 'tool.kind.run', text: 'cargo test', code: true });
    expect(line('list_dir', { path: 'src/ui' })).toMatchObject({ verb: 'tool.kind.list', text: 'ui', full: 'src/ui' });
    expect(line('grep', { pattern: 'todo', path: 'src' })).toMatchObject({ verb: 'tool.kind.search', text: '"todo" in src' });
  });
});
