// A session as a Markdown file or as one self-contained HTML page: messages, tool calls
// (folded in HTML), pictures embedded, and the model, tokens and cost. Pure functions
// over the session state; `exportSession` saves the result.
import type { FeedItem, SessionState, ToolCall } from '../state/reducer';
import { parseBlocks, parseInline } from './markdown';

export type ExportFormat = 'md' | 'html';

/** Words of the file, in the language of the interface. Kept apart so the functions stay pure. */
export interface ExportWords {
  user: string;
  assistant: string;
  tools: string;
  project: string;
  models: string;
  created: string;
  exported: string;
  tokensIn: string;
  tokensOut: string;
  cost: string;
  turns: string;
  error: string;
  thinking: string;
  output: string;
  image: string;
  generator: string;
}

export interface ExportInput {
  state: SessionState;
  words: ExportWords;
  /** Pictures by path, as data URLs; a picture missing here is named instead. */
  images: Map<string, string>;
  /** Dates and numbers, formatted by the caller in the language of the interface. */
  fmtDate: (at: number) => string;
  fmtNumber: (n: number) => string;
  fmtCost: (usd: number) => string;
  now: number;
  /** The language of the interface, so the page reads in its direction: `en` and `ltr` by default. */
  lang?: string;
  dir?: 'ltr' | 'rtl';
}

export interface Totals {
  models: string[];
  tokensIn: number;
  tokensOut: number;
  cost: number | null;
  turns: number;
}

/** Models used, tokens and cost summed over the finished turns. */
export function totals(state: SessionState): Totals {
  const models = new Set<string>();
  let tokensIn = 0;
  let tokensOut = 0;
  let cost: number | null = null;
  let turns = 0;
  for (const it of state.items) {
    if (it.type === 'assistant' && it.model) models.add(it.model);
    if (it.type === 'turn') {
      turns++;
      tokensIn += it.usage.prompt_tokens;
      tokensOut += it.usage.completion_tokens;
      if (it.cost !== null) cost = (cost ?? 0) + it.cost;
    }
  }
  if (!models.size && state.summary.model) models.add(state.summary.model);
  if (!models.size && state.summary.engine.agent_name) models.add(state.summary.engine.agent_name);
  return { models: [...models], tokensIn, tokensOut, cost, turns };
}

/** Paths of every picture the session shows. */
export function imagePaths(state: SessionState): string[] {
  const out: string[] = [];
  for (const it of state.items) {
    if (it.type !== 'tools') continue;
    for (const c of it.calls) {
      if (c.result?.kind === 'images') out.push(...c.result.images.map((i) => i.path));
      if ((c.result?.kind === 'browser' || c.result?.kind === 'app_view') && c.result.frame_path) out.push(c.result.frame_path);
      if (c.result?.kind === 'ui_check') out.push(...c.result.shots.flatMap((s) => (s.frame_path ? [s.frame_path] : [])));
      if (c.result?.kind === 'visual') out.push(...visualPaths(c.result));
    }
  }
  return out;
}

/** A file name from the title: letters, digits and dashes. */
export function fileName(title: string, format: ExportFormat): string {
  const base = title.normalize('NFKD').replace(/[^\p{L}\p{N}]+/gu, '-').replace(/^-+|-+$/g, '').slice(0, 60) || 'session';
  return `${base}.${format}`;
}

const callOutput = (c: ToolCall): string => {
  const r = c.result;
  if (!r) return c.output;
  switch (r.kind) {
    case 'text':
    case 'videos':
      return r.text;
    case 'command':
      return r.output;
    case 'diff':
      return r.diff;
    case 'file':
      return r.diff ?? r.text;
    case 'browser':
      return r.text ?? `${r.title} ${r.url}`;
    case 'app_view':
      return `${r.title} ${r.url}\n${r.outline}`;
    case 'ui_check':
      return r.findings.map((f) => `${f.severity} ${f.rule} ${f.selector}: ${f.reason}`).join('\n');
    case 'images':
      return '';
    case 'serial':
      return r.lines.map((l) => `${l.dir === 'tx' ? '> ' : ''}${l.text}`).join('\n');
    case 'capture':
      return r.camera;
    case 'mqtt':
      return r.messages.map((m) => `${m.topic}: ${m.payload}`).join('\n');
    case 'simulator':
      return r.output;
    case 'visual':
      return r.screens.map((s) => `${s.state} ${s.key} ${s.target.url}${s.regions.length ? `: ${s.regions.map((g) => g.elements.join(', ') || `${Math.round(g.rect.x)},${Math.round(g.rect.y)}`).join('; ')}` : ''}`).join('\n');
    case 'app_logs':
      return r.entries.map((e) => `${e.level} ${e.kind} ${e.method && e.url ? `${e.method} ${e.url}: ` : ''}${e.text}${e.source ? ` (${e.source})` : ''}`).join('\n');
  }
};

const callImages = (c: ToolCall): string[] => {
  const r = c.result;
  if (r?.kind === 'images' || r?.kind === 'videos') return r.images.map((i) => i.path);
  if ((r?.kind === 'browser' || r?.kind === 'app_view') && r.frame_path) return [r.frame_path];
  if (r?.kind === 'ui_check') return r.shots.flatMap((s) => (s.frame_path ? [s.frame_path] : []));
  if (r?.kind === 'capture') return r.shots.map((s) => s.path);
  if (r?.kind === 'simulator' && r.screenshot) return [r.screenshot];
  if (r?.kind === 'visual') return visualPaths(r);
  return [];
};

/** The shots of a visual run: the new one of each screen and its diff. */
function visualPaths(r: Extract<NonNullable<ToolCall['result']>, { kind: 'visual' }>): string[] {
  return r.screens.flatMap((s) => [s.current_path, s.diff_path].filter((p): p is string => !!p));
}

/** A code fence long enough not to end inside the text. */
const fence = (text: string) => '`'.repeat(Math.max(3, ...[...text.matchAll(/`+/g)].map((m) => m[0].length + 1)));

const metaLines = (input: ExportInput, sum: Totals): [string, string][] => {
  const { state, words: w } = input;
  const lines: [string, string][] = [
    [w.project, state.summary.project_path],
    [w.models, sum.models.join(', ') || '-'],
    [w.created, input.fmtDate(state.summary.created_at)],
    [w.exported, input.fmtDate(input.now)],
    [w.turns, input.fmtNumber(sum.turns)],
    [w.tokensIn, input.fmtNumber(sum.tokensIn)],
    [w.tokensOut, input.fmtNumber(sum.tokensOut)],
  ];
  if (sum.cost !== null) lines.push([w.cost, input.fmtCost(sum.cost)]);
  return lines;
};

// ---------- Markdown ----------

export function toMarkdown(input: ExportInput): string {
  const { state, words: w } = input;
  const sum = totals(state);
  const out: string[] = [`# ${state.summary.title || w.generator}`, ''];
  for (const [k, v] of metaLines(input, sum)) out.push(`- **${k}:** ${v}`);
  out.push('');
  const picture = (path: string) => {
    const url = input.images.get(path);
    return url ? `![${w.image}](${url})` : `*${w.image}: ${path}*`;
  };
  for (const it of state.items) {
    if (it.type === 'user') out.push(`## ${w.user}`, '', it.text, '');
    else if (it.type === 'assistant') {
      if (it.first) out.push(`## ${w.assistant}${it.model ? ` (${it.model})` : ''}`, '');
      if (it.reasoning) out.push(`<details><summary>${w.thinking}</summary>`, '', it.reasoning, '', '</details>', '');
      if (it.text) out.push(it.text, '');
    } else if (it.type === 'tools') {
      for (const c of it.calls) {
        const text = callOutput(c);
        out.push(`<details><summary>${c.label}: ${escapeHtml(c.title)}</summary>`, '');
        const f = fence(c.arguments);
        out.push(`${f}json`, c.arguments, f, '');
        if (text) {
          const g = fence(text);
          out.push(`**${w.output}:**`, '', g, text, g, '');
        }
        out.push('</details>', '');
        for (const p of callImages(c)) out.push(picture(p), '');
      }
    } else if (it.type === 'error') out.push(`> **${w.error}:** ${it.message}`, '');
    else if (it.type === 'tasks') out.push(...it.steps.map((s) => `- [${s.status === 'completed' ? 'x' : ' '}] ${s.content}`), '');
  }
  out.push('---', `*${w.generator}*`, '');
  return out.join('\n');
}

// ---------- HTML ----------

export const escapeHtml = (s: string) => s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;').replace(/"/g, '&quot;').replace(/'/g, '&#39;');

const inlineHtml = (text: string) =>
  parseInline(text)
    .map((n) => {
      const t = escapeHtml(n.text);
      if (n.t === 'code') return `<code>${t}</code>`;
      if (n.t === 'b') return `<b>${t}</b>`;
      if (n.t === 'i') return `<em>${t}</em>`;
      if (n.t === 'a') return `<a href="${escapeHtml(n.href)}" rel="noreferrer">${t}</a>`;
      return t;
    })
    .join('');

/** Markdown of a message as HTML; everything from the text is escaped. */
export function markdownHtml(text: string): string {
  return parseBlocks(text)
    .map((b) => {
      if (b.t === 'h') return `<h3>${inlineHtml(b.text)}</h3>`;
      if (b.t === 'p') return `<p>${inlineHtml(b.text)}</p>`;
      if (b.t === 'table')
        return `<table><thead><tr>${b.head.map((h) => `<th>${inlineHtml(h)}</th>`).join('')}</tr></thead><tbody>${b.rows.map((r) => `<tr>${r.map((c) => `<td>${inlineHtml(c)}</td>`).join('')}</tr>`).join('')}</tbody></table>`;
      if (b.t !== 'code') return `<${b.t}>${b.items.map((i) => `<li>${inlineHtml(i)}</li>`).join('')}</${b.t}>`;
      return `<pre><code${b.lang ? ` data-lang="${escapeHtml(b.lang)}"` : ''}>${escapeHtml(b.code)}</code></pre>`;
    })
    .join('\n');
}

/** The product's colours in both themes, the fonts the system has. No scripts. */
const STYLE = `
:root{color-scheme:light dark;--bg:#F6F3EE;--card:#FFFFFF;--sunk:#EFEBE4;--line:#DDD7CC;--text:#22261F;--muted:#6B6F66;--accent:#B5651D;--bad:#B3261E}
@media (prefers-color-scheme:dark){:root{--bg:#1A1D18;--card:#22261F;--sunk:#121410;--line:#33382F;--text:#E8E6E1;--muted:#9A9D94;--accent:#E0A35C;--bad:#F2B8B5}}
*{box-sizing:border-box}
body{margin:0;background:var(--bg);color:var(--text);font:15px/1.6 system-ui,-apple-system,"Segoe UI",Roboto,sans-serif}
main{max-width:860px;margin:0 auto;padding:40px 24px 64px}
h1{font-size:24px;line-height:1.3;margin:0 0 16px}
h3{font-size:16px;margin:16px 0 8px}
dl{display:grid;grid-template-columns:max-content 1fr;gap:4px 16px;margin:0 0 32px;padding:16px;border:1px solid var(--line);border-radius:12px;background:var(--card);font-size:13px}
dt{color:var(--muted)}dd{margin:0;overflow-wrap:anywhere}
.msg{margin:0 0 20px}
.who{font-size:12px;font-weight:600;letter-spacing:.04em;text-transform:uppercase;color:var(--muted);margin-bottom:6px}
.user .body{background:var(--card);border:1px solid var(--line);border-radius:12px;padding:12px 16px;white-space:pre-wrap}
.assistant .body p{margin:0 0 10px}
pre{background:var(--sunk);border:1px solid var(--line);border-radius:8px;padding:12px;overflow:auto;font:13px/1.5 ui-monospace,"Cascadia Mono",Consolas,monospace;white-space:pre}
code{font-family:ui-monospace,"Cascadia Mono",Consolas,monospace;font-size:.92em}
p code,li code{background:var(--sunk);border-radius:4px;padding:1px 4px}
details{border:1px solid var(--line);border-radius:10px;background:var(--card);margin:0 0 8px}
summary{cursor:pointer;padding:8px 12px;font-size:13px}
summary b{color:var(--accent);font-weight:600;margin-inline-end:6px;text-transform:uppercase;font-size:11px;letter-spacing:.05em}
details>div{padding:0 12px 12px}
.label{font-size:12px;color:var(--muted);margin:8px 0 4px}
.err{border-inline-start:3px solid var(--bad);padding:8px 12px;background:var(--card);border-radius:6px;margin:0 0 16px}
img{max-width:100%;border-radius:8px;border:1px solid var(--line);display:block;margin:8px 0}
table{border-collapse:collapse;margin:8px 0}th,td{border:1px solid var(--line);padding:4px 8px;text-align:start}
a{color:var(--accent)}
footer{margin-top:40px;color:var(--muted);font-size:12px;text-align:center}
.think{color:var(--muted);white-space:pre-wrap;font-size:13px}
`;

export function toHtml(input: ExportInput): string {
  const { state, words: w } = input;
  const sum = totals(state);
  const title = escapeHtml(state.summary.title || w.generator);
  const body: string[] = [];
  const picture = (path: string) => {
    const url = input.images.get(path);
    // Only pictures read by the app itself become data URLs; nothing is loaded from outside.
    return url && /^data:image\/(png|jpeg|webp|gif);base64,[A-Za-z0-9+/=]+$/.test(url) ? `<img alt="${escapeHtml(w.image)}" src="${url}">` : `<p class="label">${escapeHtml(w.image)}: ${escapeHtml(path)}</p>`;
  };
  const item = (it: FeedItem) => {
    if (it.type === 'user') body.push(`<section class="msg user"><div class="who">${escapeHtml(w.user)}</div><div class="body">${escapeHtml(it.text)}</div></section>`);
    else if (it.type === 'assistant') {
      const who = it.first ? `<div class="who">${escapeHtml(w.assistant)}${it.model ? ` · ${escapeHtml(it.model)}` : ''}</div>` : '';
      const think = it.reasoning ? `<details><summary>${escapeHtml(w.thinking)}</summary><div class="think">${escapeHtml(it.reasoning)}</div></details>` : '';
      body.push(`<section class="msg assistant">${who}${think}<div class="body">${markdownHtml(it.text)}</div></section>`);
    } else if (it.type === 'tools') {
      for (const c of it.calls) {
        const text = callOutput(c);
        body.push(
          `<details class="tool"><summary><b>${escapeHtml(c.label)}</b>${escapeHtml(c.title)}</summary><div>` +
            `<pre><code>${escapeHtml(c.arguments)}</code></pre>` +
            (text ? `<div class="label">${escapeHtml(w.output)}</div><pre><code>${escapeHtml(text)}</code></pre>` : '') +
            `</div></details>`,
        );
        for (const p of callImages(c)) body.push(picture(p));
      }
    } else if (it.type === 'error') body.push(`<div class="err"><b>${escapeHtml(w.error)}:</b> ${escapeHtml(it.message)}</div>`);
    else if (it.type === 'tasks') body.push(`<ul>${it.steps.map((s) => `<li>${s.status === 'completed' ? '✓ ' : ''}${escapeHtml(s.content)}</li>`).join('')}</ul>`);
  };
  state.items.forEach(item);
  const meta = metaLines(input, sum)
    .map(([k, v]) => `<dt>${escapeHtml(k)}</dt><dd>${escapeHtml(v)}</dd>`)
    .join('');
  return `<!doctype html>
<html lang="${escapeHtml(input.lang ?? 'en')}" dir="${input.dir ?? 'ltr'}">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'; img-src data:">
<meta name="generator" content="${escapeHtml(w.generator)}">
<title>${title}</title>
<style>${STYLE}</style>
</head>
<body>
<main>
<h1>${title}</h1>
<dl>${meta}</dl>
${body.join('\n')}
<footer>${escapeHtml(w.generator)}</footer>
</main>
</body>
</html>
`;
}
