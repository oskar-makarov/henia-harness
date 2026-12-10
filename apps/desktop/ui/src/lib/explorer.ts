// The project tree of the Files tab: folders read one at a time from the desktop shell,
// Git's marks, and a stand-in project on demo data.
import { isDesktop, remoteClient } from '../transport';
import { DEMO_TERMINAL } from './terminals';
import { CONFLICTED } from '../transport/mockMerge';
import { spaceClient, spaceEdit, spaceFiles } from './spaceClient';

export interface FsEntry {
  name: string;
  path: string;
  dir: boolean;
  hidden: boolean;
}

export interface FsText {
  text: string | null;
  size: number;
}

export const explorerAvailable = !!spaceClient || isDesktop || DEMO_TERMINAL;
/** Office files are written from the computer only: a phone reads them. */
export const canEditFiles = !!spaceClient && !remoteClient;

const invoke = async <T,>(command: string, args?: Record<string, unknown>) => (await import('@tauri-apps/api/core')).invoke<T>(command, args);

// ---------- Demo project ----------

const DEMO: Record<string, string> = {
  'Cargo.toml': '[workspace]\nmembers = ["crates/*"]\nresolver = "2"\n',
  'README.md': '# Henia\n\nA desktop harness for AI coding agents.\n',
  '.gitignore': 'target/\nnode_modules/\n',
  '.env': 'HENIA_TOKEN=demo\n',
  'crates/core/Cargo.toml': '[package]\nname = "henia-core"\n',
  'crates/core/src/lib.rs': 'pub mod session;\n',
  'crates/core/src/session/mod.rs': 'pub mod queue;\npub mod runner;\n',
  'crates/core/src/session/queue.rs':
    '//! Input that arrives while a step runs waits here.\nuse std::collections::VecDeque;\n\npub struct InputQueue {\n    items: VecDeque<String>,\n    cap: usize,\n}\n\nimpl InputQueue {\n    pub fn new(cap: usize) -> Self {\n        Self { items: VecDeque::new(), cap }\n    }\n\n    pub fn push(&mut self, text: String) -> bool {\n        if self.items.len() == self.cap {\n            return false;\n        }\n        self.items.push_back(text);\n        true\n    }\n}\n',
  'crates/core/src/session/runner.rs': 'use super::queue::InputQueue;\n\npub struct SessionRunner {\n    queue: InputQueue,\n}\n',
  'target/debug/henia': '',
  'docs/remote.md': '# Remote access\n',
};
const DEMO_GIT: Record<string, string> = { 'crates/core/src/session/runner.rs': 'M', 'crates/core/src/session/queue.rs': '?', 'target/': '!', '.env': '!' };

function demoList(dir: string): FsEntry[] {
  const prefix = dir ? `${dir}/` : '';
  const seen = new Map<string, FsEntry>();
  for (const path of Object.keys(DEMO)) {
    if (!path.startsWith(prefix)) continue;
    const rest = path.slice(prefix.length);
    const name = rest.split('/')[0];
    const isDir = rest.includes('/');
    seen.set(name, { name, path: prefix + name, dir: isDir, hidden: name.startsWith('.') });
  }
  return [...seen.values()].sort((a, b) => Number(b.dir) - Number(a.dir) || a.name.localeCompare(b.name));
}

// ---------- Calls ----------

const entries = (dir: string, files: { name: string; is_dir: boolean }[]): FsEntry[] =>
  files.map((e) => ({ name: e.name, path: dir ? `${dir}/${e.name}` : e.name, dir: e.is_dir, hidden: e.name.startsWith('.') }))
    .sort((a, b) => Number(b.dir) - Number(a.dir) || a.name.localeCompare(b.name));
/** With `hidden` an Office folder is read by the editor, which also lists `.env` and other dotfiles. An old bridge or core fails loudly (its error reaches the tree), never silently without them. */
export const listDir = async (root: string, dir: string, hidden = false): Promise<FsEntry[]> => {
  if (!spaceClient) return isDesktop ? invoke('fs_list', { root, dir }) : demoList(dir);
  if (hidden && canEditFiles) {
    const edited = await spaceEdit(root, { action: 'list', path: dir });
    if (!Array.isArray(edited.files)) throw new Error('Invalid Office file listing.');
    if (edited.truncated) throw new Error('Office directory is too large to list completely.');
    return entries(dir, edited.files);
  }
  const result = await spaceFiles(root, dir);
  if (!Array.isArray(result.files)) throw new Error('Invalid Office file listing.');
  if (result.truncated) throw new Error('Office directory is too large to list completely.');
  return entries(dir, result.files);
};
export const gitStatus = (root: string): Promise<Record<string, string>> => (spaceClient ? Promise.resolve({}) : isDesktop ? invoke('fs_git', { root }) : Promise.resolve(DEMO_GIT));
/** A copy's folder on demo data: the project with the merge queue's conflict markers in it. */
const demoText = (root: string, path: string) => (root.includes('workspaces') ? (CONFLICTED[path] ?? DEMO[path]) : DEMO[path]) ?? null;
export const readFile = async (root: string, path: string): Promise<FsText> => {
  if (!spaceClient) return isDesktop ? invoke('fs_read', { root, path }) : { text: demoText(root, path), size: (demoText(root, path) ?? '').length };
  const result = await spaceFiles(root, path, true);
  if (typeof result.data !== 'string') throw new Error('Invalid Office document response.');
  return { text: result.data, size: new TextEncoder().encode(result.data).length };
};
/** The text of an Office file for editing, with the hash the next save must present. */
export const editRead = async (root: string, path: string): Promise<{ text: string; hash: string; eol: string }> => {
  const r = await spaceEdit(root, { action: 'read', path });
  if (typeof r.data !== 'string' || typeof r.hash !== 'string' || typeof r.eol !== 'string') throw new Error('Invalid Office document response.');
  return { text: r.data, hash: r.hash, eol: r.eol };
};
export const editWrite = async (root: string, path: string, data: string, expectedHash: string): Promise<{ hash: string }> => {
  const r = await spaceEdit(root, { action: 'write', path, data, expectedHash });
  if (typeof r.hash !== 'string') throw new Error('Invalid Office save response.');
  return { hash: r.hash };
};
export const editCreate = async (root: string, path: string): Promise<void> => { await spaceEdit(root, { action: 'write', path, data: '', create: true }); };
export const editMkdir = async (root: string, path: string): Promise<void> => { await spaceEdit(root, { action: 'mkdir', path }); };
export const reveal = (root: string, path: string): Promise<void> => (isDesktop ? invoke('fs_reveal', { root, path }) : Promise.resolve());

// ---------- Marks ----------

/** Ignored by Git: the path itself or a folder above it is listed as ignored. */
export function isIgnored(path: string, git: Record<string, string>): boolean {
  if (git[path] === '!') return true;
  const parts = path.split('/');
  for (let i = 1; i <= parts.length; i++) if (git[`${parts.slice(0, i).join('/')}/`] === '!') return true;
  return false;
}

/** The mark of a file, or for a folder the strongest mark of what it holds. */
export function markOf(entry: Pick<FsEntry, 'path' | 'dir'>, git: Record<string, string>): string | null {
  if (isIgnored(entry.path, git)) return '!';
  if (!entry.dir) return git[entry.path] ?? null;
  const prefix = `${entry.path}/`;
  let mark: string | null = null;
  for (const [p, m] of Object.entries(git)) {
    if (m === '!' || !p.startsWith(prefix)) continue;
    if (m === 'M' || m === 'D' || m === 'R') return 'M';
    mark = mark ?? m;
  }
  return mark;
}

/** Shown unless hidden files are on: not dot files, not what Git ignores. */
export const visible = (e: FsEntry, git: Record<string, string>, showHidden: boolean) => showHidden || (!e.hidden && !isIgnored(e.path, git));

const LANGS: Record<string, string> = { rs: 'rust', ts: 'typescript', tsx: 'typescript', js: 'javascript', jsx: 'javascript', mjs: 'javascript', json: 'json', md: 'markdown', toml: 'toml', yml: 'yaml', yaml: 'yaml', py: 'python', go: 'go', css: 'css', html: 'xml', xml: 'xml', svg: 'xml', sh: 'bash', ps1: 'powershell', sql: 'sql', java: 'java', kt: 'kotlin', c: 'c', h: 'c', cpp: 'cpp', cs: 'csharp', rb: 'ruby', php: 'php', swift: 'swift' };
export const langOf = (path: string) => LANGS[path.split('.').pop()?.toLowerCase() ?? ''] ?? '';
