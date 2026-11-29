import { t } from '../i18n';
import { useApp } from '../state/store';
import { usePreview } from './artifacts';
import { documentPath, resolveDocumentPath } from './documentLinks';
import { spaceClient, spaceFiles } from './spaceClient';
import { mediaBlob } from './media';

export interface DocumentRef { path: string; root: string; sessionId: string | null }

export async function documentBlob(ref: DocumentRef, signal?: AbortSignal): Promise<Blob> {
  if (!spaceClient) {
    if (!ref.sessionId) throw new Error(t('documents.session'));
    return mediaBlob(ref.path, ref.sessionId, signal);
  }
  const prefix = `${ref.root.replace(/\/+$/, '')}/`;
  if (!ref.path.startsWith(prefix)) throw new Error('Choose a document inside the Office project.');
  const parts: string[] = [];
  for (const part of ref.path.slice(prefix.length).split('/')) {
    if (!part || part === '.') continue;
    if (part === '..') {
      if (!parts.length) throw new Error('Choose a document inside the Office project.');
      parts.pop();
    } else parts.push(part);
  }
  signal?.throwIfAborted();
  const result = await spaceFiles(ref.root, parts.join('/'), true);
  signal?.throwIfAborted();
  if (typeof result.data !== 'string') throw new Error('The Office bridge supports UTF-8 documents only.');
  return new Blob([result.data], { type: 'text/plain;charset=utf-8' });
}
export type DocumentKind = 'pdf' | 'markdown' | 'html' | 'svg' | 'text' | 'unsupported';
const TEXT = /^(txt|text|log|csv|tsv|json|jsonl|xml|yaml|yml|toml|ini|cfg|conf|css|js|mjs|cjs|jsx|ts|tsx|rs|py|sh|ps1|sql|c|h|cpp|cs|go|java|rb|diff|patch)$/;

export function documentKind(path: string): DocumentKind {
  if (/^(readme|license|licence|changelog|authors|notice)$/i.test(path.split(/[\\/]/).pop() ?? '')) return 'text';
  const ext = path.split('.').pop()?.toLowerCase() ?? '';
  if (ext === 'pdf' || ext === 'svg') return ext;
  if (ext === 'md' || ext === 'markdown' || ext === 'mdown') return 'markdown';
  if (ext === 'html' || ext === 'htm') return 'html';
  return TEXT.test(ext) ? 'text' : 'unsupported';
}

/** Сессия фиксируется до асинхронного чтения файла. */
export function openDocument(href: string, from?: DocumentRef, root?: string) {
  const path = documentPath(href);
  if (!path) return;
  const state = useApp.getState();
  const sessionId = from ? from.sessionId : state.activeId;
  const project = root ?? from?.root ?? (sessionId ? state.sessions[sessionId]?.summary.project_path : null) ?? state.projectPath;
  usePreview.getState().showDocument({ path: resolveDocumentPath(path, project, from?.path), root: project, sessionId });
  state.setPanel(true, 'preview');
}

/** Двоичные данные и ошибки кодировки нельзя выдавать за текстовый preview. */
export async function documentText(blob: Blob): Promise<string> {
  const text = new TextDecoder('utf-8', { fatal: true }).decode(await blob.arrayBuffer());
  if (text.includes('\0')) throw new Error(t('file.binary'));
  return text;
}

export function downloadDocument(blob: Blob, name: string) {
  const url = URL.createObjectURL(new Blob([blob], { type: 'application/octet-stream' }));
  const link = document.createElement('a');
  link.href = url;
  link.download = name;
  link.click();
  setTimeout(() => URL.revokeObjectURL(url), 10_000);
}
