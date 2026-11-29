// A small markdown reader for agent output: headings, paragraphs, lists,
// tables, fenced code and inline code, bold, italic, links.

import { documentPath } from './documentLinks';

export type Block =
  | { t: 'h'; raw: string; text: string }
  | { t: 'p'; raw: string; text: string }
  | { t: 'ul' | 'ol'; raw: string; items: string[] }
  | { t: 'table'; raw: string; head: string[]; rows: string[][] }
  | { t: 'code'; raw: string; lang: string; title: string; code: string };

const FENCE = /^```/;
const HEADING = /^#{1,6}\s+/;
const BULLET = /^\s*[-*]\s+/;
const NUMBER = /^\s*\d+[.)]\s+/;
const ROW = /^\s*\|.*\|\s*$/;
const RULE = /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)*\|?\s*$/;

const cells = (line: string) => line.trim().replace(/^\||\|$/g, '').split('|').map((c) => c.trim());

export function parseBlocks(src: string): Block[] {
  const lines = src.split('\n');
  const out: Block[] = [];
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    const start = i;
    const raw = () => lines.slice(start, i).join('\n');
    if (!line.trim()) {
      i++;
    } else if (FENCE.test(line)) {
      const [lang = '', ...rest] = line.slice(3).trim().split(/\s+/);
      i++;
      while (i < lines.length && !FENCE.test(lines[i])) i++;
      const code = lines.slice(start + 1, i).join('\n');
      i++;
      out.push({ t: 'code', raw: raw(), lang, title: rest.join(' '), code });
    } else if (HEADING.test(line)) {
      i++;
      out.push({ t: 'h', raw: raw(), text: line.replace(HEADING, '') });
    } else if (ROW.test(line) && RULE.test(lines[i + 1] ?? '')) {
      i += 2;
      while (i < lines.length && ROW.test(lines[i])) i++;
      out.push({ t: 'table', raw: raw(), head: cells(line), rows: lines.slice(start + 2, i).map(cells) });
    } else if (BULLET.test(line) || NUMBER.test(line)) {
      const marker = BULLET.test(line) ? BULLET : NUMBER;
      const items: string[] = [];
      while (i < lines.length && lines[i].trim() && (marker.test(lines[i]) || /^\s+\S/.test(lines[i]))) {
        if (marker.test(lines[i])) items.push(lines[i].replace(marker, ''));
        else items[items.length - 1] += ' ' + lines[i].trim();
        i++;
      }
      out.push({ t: marker === BULLET ? 'ul' : 'ol', raw: raw(), items });
    } else {
      while (i < lines.length && lines[i].trim() && !FENCE.test(lines[i]) && !HEADING.test(lines[i]) && !BULLET.test(lines[i]) && !NUMBER.test(lines[i])) i++;
      out.push({ t: 'p', raw: raw(), text: lines.slice(start, i).join(' ') });
    }
  }
  return out;
}

export type Inline = { t: 'text' | 'code' | 'b' | 'i'; text: string } | { t: 'a'; text: string; href: string };

const INLINE = /`([^`]+)`|\*\*([^*]+)\*\*|\*([^*\s][^*]*)\*|\[([^\]]+)\]\((<[^>\r\n]+>|[^)\s]+)\)/g;

export function parseInline(text: string): Inline[] {
  const out: Inline[] = [];
  let last = 0;
  for (const m of text.matchAll(INLINE)) {
    if (m.index > last) out.push({ t: 'text', text: text.slice(last, m.index) });
    if (m[1] !== undefined) out.push({ t: 'code', text: m[1] });
    else if (m[2] !== undefined) out.push({ t: 'b', text: m[2] });
    else if (m[3] !== undefined) out.push({ t: 'i', text: m[3] });
    else {
      const href = m[5].replace(/^<|>$/g, '');
      if (/^https?:/i.test(href) || documentPath(href)) out.push({ t: 'a', text: m[4], href });
      else out.push({ t: 'text', text: m[0] });
    }
    last = m.index + m[0].length;
  }
  if (last < text.length) out.push({ t: 'text', text: text.slice(last) });
  return out;
}
