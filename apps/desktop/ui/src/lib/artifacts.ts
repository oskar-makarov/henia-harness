// Artifacts: code in a reply that can be shown as it is meant to look. HTML pages, SVG
// pictures, Mermaid diagrams, Vega and Vega-Lite charts and self-contained React
// components. The same name in later replies makes a new version.
import { create } from 'zustand';
import type { DocumentRef } from './documents';
import type { FeedItem } from '../state/reducer';
import { parseBlocks } from './markdown';

export type ArtifactKind = 'html' | 'svg' | 'mermaid' | 'vega' | 'react' | 'markdown' | 'text';

export interface ArtifactVersion {
  /** `<message id>:<block index>`, stable while the message stays. */
  id: string;
  kind: ArtifactKind;
  source: string;
  at: number;
}

export interface Artifact {
  /** The title of the code block, else the kind and its order. */
  key: string;
  name: string;
  kind: ArtifactKind;
  versions: ArtifactVersion[];
}

const MERMAID = /^\s*(graph|flowchart|sequenceDiagram|classDiagram|stateDiagram(-v2)?|erDiagram|gantt|pie|journey|gitGraph|mindmap|timeline|quadrantChart|xychart-beta|sankey-beta|block-beta)\b/;

/** What a code block is, if it can be previewed. */
export function artifactKind(lang: string, code: string): ArtifactKind | null {
  const l = lang.toLowerCase();
  const text = code.trim();
  if (!text) return null;
  if (l === 'md' || l === 'markdown') return 'markdown';
  if (['txt', 'text', 'plaintext'].includes(l)) return 'text';
  if (l === 'mermaid' || (l === '' && MERMAID.test(text))) return 'mermaid';
  if (l === 'svg' || ((l === 'xml' || l === '') && /^(<\?xml[^>]*>\s*)?<svg[\s/>]/i.test(text))) return 'svg';
  if (l === 'html' || l === 'htm' || (l === '' && /^<!doctype html|^<html[\s>]/i.test(text))) return /<[a-z!]/i.test(text) ? 'html' : null;
  if (l === 'vega' || l === 'vega-lite' || l === 'vegalite' || ((l === 'json' || l === '') && /"\$schema"\s*:\s*"https:\/\/vega\.github\.io\/schema\/vega(-lite)?\//.test(text))) {
    try {
      JSON.parse(text);
      return 'vega';
    } catch {
      return null;
    }
  }
  if (['jsx', 'tsx', 'react'].includes(l) || (['js', 'javascript', 'ts', 'typescript'].includes(l) && /export\s+default/.test(text) && /<[A-Za-z][\s\S]*>/.test(text) && /\breturn\s*\(?\s*</.test(text))) {
    return /export\s+default|function\s+[A-Z]\w*\s*\(/.test(text) ? 'react' : null;
  }
  return null;
}

/** The artifacts of a session, in the order they first appeared. */
export function collectArtifacts(items: FeedItem[]): Artifact[] {
  const byKey = new Map<string, Artifact>();
  const counts = new Map<ArtifactKind, number>();
  for (const it of items) {
    if (it.type !== 'assistant' || it.streaming) continue;
    parseBlocks(it.text).forEach((b, i) => {
      if (b.t !== 'code') return;
      const kind = artifactKind(b.lang, b.code);
      if (!kind) return;
      const title = b.title.trim();
      let key = title ? `title:${title}` : '';
      if (!key) {
        const n = (counts.get(kind) ?? 0) + 1;
        counts.set(kind, n);
        key = `${kind}:${n}`;
      }
      const version: ArtifactVersion = { id: `${it.id}:${i}`, kind, source: b.code, at: it.at };
      const found = byKey.get(key);
      if (found) found.versions.push(version);
      else byKey.set(key, { key, name: title, kind, versions: [version] });
    });
  }
  return [...byKey.values()];
}

/** The artifact and version a block of a message belongs to. */
export function findVersion(artifacts: Artifact[], versionId: string): { artifact: Artifact; index: number } | null {
  for (const artifact of artifacts) {
    const index = artifact.versions.findIndex((v) => v.id === versionId);
    if (index >= 0) return { artifact, index };
  }
  return null;
}

export const EXTENSIONS: Record<ArtifactKind, string> = { html: 'html', svg: 'svg', mermaid: 'mmd', vega: 'json', react: 'jsx', markdown: 'md', text: 'txt' };

/** Which artifact the Preview tab shows: by key, and the version, newest when null. */
export const usePreview = create<{ key: string | null; version: number | null; document: DocumentRef | null; showDocument(document: DocumentRef | null): void; show(key: string, version?: number | null): void }>((set) => ({
  key: null,
  document: null,
  showDocument: (document) => set({ document }),
  version: null,
  show: (key, version = null) => set({ key, version, document: null }),
}));
