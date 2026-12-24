// How tool calls of the core look in the UI: kind, label and the one-line title.
import type { Key } from '../i18n';
import type { PermissionRequest } from './types';
import type { ToolCallKind } from '@protocol/ToolCallKind';
import type { ToolResult } from '@protocol/ToolResult';

export type ToolView = 'read' | 'edit' | 'run' | 'search' | 'plan' | 'mcp' | 'browser' | 'screen' | 'image' | 'web' | 'app' | 'check' | 'serial' | 'camera' | 'mqtt' | 'sim';

const KINDS: Record<string, { view: ToolView; labelKey: Key }> = {
  read_file: { view: 'read', labelKey: 'tool.kind.read' },
  list_dir: { view: 'read', labelKey: 'tool.kind.list' },
  glob: { view: 'search', labelKey: 'tool.kind.find' },
  grep: { view: 'search', labelKey: 'tool.kind.search' },
  write_file: { view: 'edit', labelKey: 'tool.kind.write' },
  edit_file: { view: 'edit', labelKey: 'tool.kind.edit' },
  shell: { view: 'run', labelKey: 'tool.kind.run' },
  update_plan: { view: 'plan', labelKey: 'tool.kind.plan' },
  ask_owner: { view: 'plan', labelKey: 'tool.kind.ask' },
  propose_decision: { view: 'plan', labelKey: 'tool.kind.decision' },
  browser_navigate: { view: 'browser', labelKey: 'tool.kind.open' },
  browser_click: { view: 'browser', labelKey: 'tool.kind.click' },
  browser_type: { view: 'browser', labelKey: 'tool.kind.type' },
  browser_screenshot: { view: 'browser', labelKey: 'tool.kind.look' },
  browser_read_text: { view: 'browser', labelKey: 'tool.kind.readPage' },
  computer: { view: 'screen', labelKey: 'tool.kind.screen' },
  generate_image: { view: 'image', labelKey: 'tool.kind.image' },
  web_fetch: { view: 'web', labelKey: 'tool.kind.fetchPage' },
  web_search: { view: 'web', labelKey: 'tool.kind.search' },
  app_open: { view: 'app', labelKey: 'tool.kind.appOpen' },
  app_view: { view: 'app', labelKey: 'tool.kind.look' },
  app_act: { view: 'app', labelKey: 'tool.kind.appAct' },
  ui_check: { view: 'check', labelKey: 'tool.kind.uiCheck' },
  serial: { view: 'serial', labelKey: 'tool.kind.serial' },
  firmware: { view: 'run', labelKey: 'tool.kind.firmware' },
  camera: { view: 'camera', labelKey: 'tool.kind.camera' },
  mqtt: { view: 'mqtt', labelKey: 'tool.kind.mqtt' },
  devices: { view: 'web', labelKey: 'tool.kind.devices' },
  simulator: { view: 'sim', labelKey: 'tool.kind.simulator' },
  visual_baseline: { view: 'check', labelKey: 'tool.kind.visualBaseline' },
  visual_compare: { view: 'check', labelKey: 'tool.kind.visualCompare' },
  app_logs: { view: 'app', labelKey: 'tool.kind.appLogs' },
  board_read: { view: 'plan', labelKey: 'tool.kind.board' },
  board_post: { view: 'plan', labelKey: 'tool.kind.boardPost' },
  board_claim: { view: 'plan', labelKey: 'tool.kind.boardClaim' },
  board_release: { view: 'plan', labelKey: 'tool.kind.boardRelease' },
};

function args(json: string): Record<string, unknown> {
  try {
    const value: unknown = JSON.parse(json || '{}');
    return value && typeof value === 'object' ? (value as Record<string, unknown>) : {};
  } catch {
    return {};
  }
}

/** How a call shows: a known tool gets a translated label, any other (MCP) its own name. */
export function describeCall(name: string, argumentsJson: string): { view: ToolView; label: string; labelKey: Key | null; title: string } {
  const a = args(argumentsJson);
  const s = (key: string) => (typeof a[key] === 'string' ? (a[key] as string) : '');
  const known = KINDS[name];
  if (!known) return { view: 'mcp', label: name, labelKey: null, title: argumentsJson.length > 120 ? argumentsJson.slice(0, 120) : argumentsJson };
  let title = s('path') || s('command');
  if (name === 'glob') title = s('pattern');
  if (name === 'grep') title = `"${s('pattern')}"${s('path') ? ` in ${s('path')}` : ''}`;
  if (name === 'list_dir') title = s('path') || '.';
  if (name.startsWith('browser_')) title = s('url') || s('text') || s('selector') || (typeof a.x === 'number' ? `${a.x}, ${a.y}` : '');
  if (name === 'generate_image') title = s('prompt');
  if (name === 'web_fetch') title = s('url');
  if (name === 'web_search') title = s('query');
  if (name === 'app_open') title = s('url') || s('command') || (typeof a.port === 'number' ? `:${a.port}` : '') || s('package') || s('bundle_id') || s('app') || s('window') || s('process') || s('device') || (a.list === true ? 'list' : '');
  if (name === 'app_view') title = [s('size'), s('theme'), s('locale'), s('selector')].filter(Boolean).join(' ');
  if (name === 'app_act') title = [s('action'), s('selector') || s('url') || s('key') || s('text') || s('direction') || (typeof a.x === 'number' ? `${a.x}, ${a.y}` : '')].filter(Boolean).join(' ');
  if (name === 'ui_check') title = s('url') || (Array.isArray(a.sizes) ? a.sizes.join(', ') : '');
  if (name === 'propose_decision') title = s('text');
  if (name === 'ask_owner') title = s('question');
  if (name === 'serial') title = [s('action'), s('port'), s('text') || s('hex')].filter(Boolean).join(' ');
  if (name === 'firmware') title = [s('action'), s('toolchain'), s('port') || s('chip'), s('path')].filter(Boolean).join(' ');
  if (name === 'camera') title = [s('action'), typeof a.camera === 'number' ? String(a.camera) : '', typeof a.count === 'number' && a.count > 1 ? `x${a.count}` : ''].filter(Boolean).join(' ');
  if (name === 'mqtt') title = [s('action'), s('broker') || s('topic'), Array.isArray(a.topics) ? a.topics.join(', ') : '', s('payload')].filter(Boolean).join(' ');
  if (name === 'devices') title = [s('action'), s('url'), Array.isArray(a.services) ? a.services.join(', ') : ''].filter(Boolean).join(' ');
  if (name === 'simulator') title = [s('action'), s('simulator'), s('path') || (typeof a.process_id === 'number' ? String(a.process_id) : '')].filter(Boolean).join(' ');
  const list = (key: string) => (Array.isArray(a[key]) ? (a[key] as unknown[]).filter((x) => typeof x === 'string').join(', ') : '');
  if (name === 'visual_baseline' || name === 'visual_compare') title = list('screens');
  if (name === 'app_logs') title = [s('level'), s('kind'), s('since'), s('url')].filter((x) => x && x !== 'all').join(' ');
  if (name === 'board_read') title = '';
  if (name === 'board_post') title = s('text');
  if (name === 'board_claim' || name === 'board_release') title = list('paths');
  if (name === 'computer') title = [s('action'), typeof a.x === 'number' ? `${a.x}, ${a.y}` : '', s('text') || s('key')].filter(Boolean).join(' ');
  return { ...known, label: name, title };
}

/** An external agent names its calls itself: its ACP category picks the card, its title is shown as is. */
const AGENT_KINDS: Partial<Record<ToolCallKind, { view: ToolView; labelKey: Key }>> = {
  read: { view: 'read', labelKey: 'tool.kind.read' },
  edit: { view: 'edit', labelKey: 'tool.kind.edit' },
  delete: { view: 'edit', labelKey: 'tool.kind.delete' },
  move: { view: 'edit', labelKey: 'tool.kind.move' },
  search: { view: 'search', labelKey: 'tool.kind.search' },
  execute: { view: 'run', labelKey: 'tool.kind.run' },
  fetch: { view: 'mcp', labelKey: 'tool.kind.fetch' },
};

export function describeAgentCall(name: string, argumentsJson: string, title: string | null, kind: ToolCallKind | null) {
  const base = describeCall(name, argumentsJson);
  if (KINDS[name]) return { ...base, title: title ?? base.title };
  // The history keeps only the name and the arguments: they tell the kind as well.
  const a = args(argumentsJson);
  const known = AGENT_KINDS[kind ?? (ofConnector(name, a) ? null : kindOf(a)) ?? 'other'];
  return { ...base, ...(known ?? {}), title: title ?? (commandOf(a) || fileOf(a) || base.title) };
}

const text = (a: Record<string, unknown>, ...keys: string[]) => {
  for (const key of keys) if (typeof a[key] === 'string' && a[key]) return a[key] as string;
  return '';
};

/** A tool of a connector says nothing of its kind: one that deletes takes a path as well. */
const CONNECTOR = /^mcp(?:__|\.)(.+?)(?:__|\.)(.+)$/;
const ofConnector = (name: string, a: Record<string, unknown>) => CONNECTOR.test(name) || (text(a, 'server') !== '' && text(a, 'tool') !== '');

/** Each CLI names the file of a call in its own way. */
const fileOf = (a: Record<string, unknown>) => text(a, 'file_path', 'filePath', 'path', 'absolute_path', 'notebook_path', 'target_file');

/** The command of a call without the shell some CLIs start it through. */
function commandOf(a: Record<string, unknown>): string {
  const words = Array.isArray(a.command) ? a.command.filter((w): w is string => typeof w === 'string') : null;
  if (words) return words.length > 2 && /^-(l?c|command)$/i.test(words[words.length - 2]) ? words[words.length - 1] : words.join(' ');
  return unwrapShell(text(a, 'command', 'cmd'));
}

function unwrapShell(command: string): string {
  const inner = /^(?:"[^"]*[\\/]|'[^']*[\\/]|\S*[\\/])?(?:pwsh|powershell|bash|zsh|sh)(?:\.exe)?["']?\s+(?:-\w+\s+)*?-(?:l?c|command)\s+([\s\S]+)$/i.exec(command.trim())?.[1];
  if (!inner) return command;
  const quote = inner[0];
  return (quote === '"' || quote === "'") && inner.length > 1 && inner.endsWith(quote) ? inner.slice(1, -1) : inner;
}

function kindOf(a: Record<string, unknown>): ToolCallKind | null {
  if (commandOf(a)) return 'execute';
  if (text(a, 'pattern')) return 'search';
  if (fileOf(a)) return ['old_string', 'new_string', 'content', 'edits', 'diff'].some((key) => key in a) ? 'edit' : 'read';
  return null;
}

/** One line of the feed: what was done, and to what. */
export interface ToolLine {
  /** The kind of work. Not said when the agent described the call itself. */
  verb: Key | string | null;
  /** `verb` is a key of the dictionary. */
  translated: boolean;
  text: string;
  /** Shown as code. */
  code: boolean;
  /** The whole command or path, for the opened call. */
  full: string;
}

const baseName = (path: string) => path.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || path;
const firstLine = (value: string) => value.trim().split('\n')[0];
/** Names agents give a call before they know what it is. */
const BLANK = /^(terminal|tool|file|read file|read|edit|write|bash|shell|exec_command|editing files?)$/i;

/** The same line for the tools of Henia and for whatever a CLI calls its own. */
export function toolLine(call: { name: string; arguments: string; view: ToolView; label: string; labelKey: Key | null; title: string; result: ToolResult | null }): ToolLine {
  const a = args(call.arguments);
  const verb = { verb: call.labelKey ?? call.label.replace(/_/g, ' '), translated: call.labelKey !== null };
  if (call.view === 'run' && (call.name === 'shell' || !KINDS[call.name])) {
    const command = commandOf(a) || (BLANK.test(call.title) ? '' : unwrapShell(call.title));
    const said = text(a, 'description', 'command_description');
    if (said) return { verb: null, translated: false, text: firstLine(said), code: false, full: command };
    return { ...verb, text: firstLine(command), code: true, full: command };
  }
  if (call.view === 'read' || call.view === 'edit') {
    const path = fileOf(a) || (call.result?.kind === 'diff' || call.result?.kind === 'file' ? call.result.path : '');
    const from = typeof a.offset === 'number' && a.offset > 0 ? a.offset : 0;
    const range = typeof a.limit === 'number' && a.limit > 0 ? ` ${from || 1}-${(from || 1) + a.limit - 1}` : '';
    if (path) return { ...verb, text: baseName(path) + (call.view === 'read' ? range : ''), code: false, full: path };
    return { ...verb, text: BLANK.test(call.title) ? '' : call.title.replace(/^(read|edit|write|delete|move)\s+/i, ''), code: false, full: '' };
  }
  if (KINDS[call.name]) return { ...verb, text: call.title, code: false, full: '' };
  if (call.view === 'search') return { ...verb, text: text(a, 'pattern', 'query') || call.title, code: false, full: '' };
  // A tool of a connector: `mcp__server__tool`, or the server and the tool apart.
  const inner = a.arguments && typeof a.arguments === 'object' ? (a.arguments as Record<string, unknown>) : a;
  const joined = CONNECTOR.exec(call.name);
  const server = joined?.[1] ?? text(a, 'server');
  const tool = joined?.[2] ?? text(a, 'tool');
  const about = firstLine(Object.entries(inner).map(([key, v]) => (/id$/i.test(key) || typeof v !== 'string' ? '' : v.trim())).find(Boolean) ?? '');
  if (server && tool) return { verb: server.replace(/_/g, ' '), translated: false, text: [tool.replace(/_/g, ' '), about].filter(Boolean).join(' · '), code: false, full: '' };
  const own = call.title && !/^[{[]/.test(call.title) ? call.title : about;
  return own && own !== call.label ? { ...verb, text: own, code: false, full: '' } : { verb: null, translated: false, text: call.label.replace(/_/g, ' '), code: false, full: '' };
}

/** The rule the core stores for "always allow": the same as `default_prefix` in henia-core. */
export function defaultPrefix(command: string): string {
  const [first = '', second] = command.trim().split(/\s+/);
  return second && !second.startsWith('-') ? `${first} ${second}` : first;
}

/** What a request asks for. `always` has the exact rule the core stores for a command. */
export function permissionText(r: PermissionRequest): { title: Key; subject: string; always: { prefix: string | null } | null } {
  if (r.tool === 'merge_queue') return { title: 'perm.title.merge', subject: r.command ?? '', always: null };
  if (r.kind === 'command') {
    const command = r.command ?? '';
    return { title: 'perm.title.command', subject: command, always: r.can_always ? { prefix: defaultPrefix(command) } : null };
  }
  if (r.kind === 'edit') return { title: 'perm.title.edit', subject: r.path ?? '', always: r.can_always ? { prefix: null } : null };
  if (r.kind === 'tool') return { title: 'perm.title.tool', subject: r.tool, always: r.can_always ? { prefix: null } : null };
  if (r.kind === 'scope') return { title: 'perm.title.scope', subject: r.path ?? '', always: r.can_always ? { prefix: null } : null };
  if (r.kind === 'secret') return { title: 'perm.title.secret', subject: r.command ?? '', always: r.can_always ? { prefix: null } : null };
  if (r.kind === 'promise') return { title: 'perm.title.promise', subject: r.command ?? '', always: null };
  if (r.kind === 'budget') return { title: 'perm.title.budget', subject: r.command ?? '', always: null };
  if (r.kind === 'internet') return { title: 'perm.title.internet', subject: r.command ?? '', always: r.can_always ? { prefix: null } : null };
  if (r.kind === 'site') return { title: 'perm.title.site', subject: r.command ?? '', always: r.can_always ? { prefix: null } : null };
  if (r.kind === 'hardware') return { title: 'perm.title.hardware', subject: r.command ?? '', always: r.can_always ? { prefix: null } : null };
  return { title: 'perm.title.read', subject: r.path ?? '', always: null };
}

export interface DiffLine {
  /** h: hunk header, x: context, a: added, d: deleted */
  t: 'h' | 'x' | 'a' | 'd';
  old?: number;
  new?: number;
  text: string;
}

/** Reads a unified diff. File headers are skipped, hunks are numbered. */
export function parseDiff(diff: string): { lines: DiffLine[]; added: number; removed: number; created: boolean } {
  const lines: DiffLine[] = [];
  let oldN = 0;
  let newN = 0;
  let added = 0;
  let removed = 0;
  let created = false;
  for (const raw of diff.split('\n')) {
    if (raw.startsWith('--- ') || raw.startsWith('+++ ')) {
      if (raw === '--- /dev/null') created = true;
      continue;
    }
    const hunk = /^@@ -(\d+)(?:,(\d+))? \+(\d+)/.exec(raw);
    if (hunk) {
      oldN = Number(hunk[1]);
      newN = Number(hunk[3]);
      if (oldN === 0 && hunk[2] === '0') created = true;
      lines.push({ t: 'h', text: raw });
    } else if (raw.startsWith('+')) {
      added++;
      lines.push({ t: 'a', new: newN++, text: raw.slice(1) });
    } else if (raw.startsWith('-')) {
      removed++;
      lines.push({ t: 'd', old: oldN++, text: raw.slice(1) });
    } else if (raw.startsWith(' ')) {
      lines.push({ t: 'x', old: oldN++, new: newN++, text: raw.slice(1) });
    }
  }
  return { lines, added, removed, created };
}

export type ErrorKind = 'network' | 'auth' | 'balance' | 'rate' | 'other';

/** Matches the messages of ProviderError in henia-provider. */
export function errorKind(message: string): ErrorKind {
  if (message.includes('(401)')) return 'auth';
  if (message.includes('(402)')) return 'balance';
  if (message.includes('(429)')) return 'rate';
  if (message.startsWith('Could not reach the provider')) return 'network';
  return 'other';
}
