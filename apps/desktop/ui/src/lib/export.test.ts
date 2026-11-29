import { describe, expect, it } from 'vitest';
import type { SessionInfo } from '../protocol/types';
import { MAIN_SESSION } from '../transport/scenarios';
import { emptySession, type FeedItem, type SessionState } from '../state/reducer';
import { fileName, imagePaths, markdownHtml, toHtml, toMarkdown, totals, type ExportInput } from './export';

const info: SessionInfo = {
  id: 's', title: 'Fix the <cart> bug', project_path: 'C:\\dev\\shop', state: 'idle', permission_mode: 'ask', provider_id: 'p', model: 'gpt-x',
  model_info: null, context_tokens: 0, last_error: null, created_at: 1, updated_at: 1, ...MAIN_SESSION,
};

const items: FeedItem[] = [
  { type: 'user', id: 'u', text: 'Run the tests <script>alert(1)</script>', at: 1 },
  { type: 'assistant', id: 'a', model: 'gpt-x', at: 2, first: true, reasoning: 'think', text: 'Running **now**.\n\n```js\nconst a = "</code>";\n```', streaming: false },
  {
    type: 'tools',
    id: 't',
    calls: [
      { id: 'c1', name: 'shell', arguments: '{"command":"pytest"}', view: 'run', label: 'Run', labelKey: null, title: 'pytest', at: 3, output: '', result: { kind: 'command', output: '1 failed', exit_code: 1, timed_out: false, truncated: false }, is_error: false, duration_ms: 10 },
      { id: 'c2', name: 'image', arguments: '{}', view: 'image', label: 'Image', labelKey: null, title: 'cat', at: 4, output: '', result: { kind: 'images', images: [{ path: 'C:/out/cat.png', provider_id: 'p', model: 'm', width: 1, height: 1, format: 'png', elapsed_ms: 1, cost_usd: null, blurred: false }], request: null }, is_error: false, duration_ms: 10 },
    ],
  },
  { type: 'turn', id: 'tn', at: 5, reason: 'finished', usage: { prompt_tokens: 1200, completion_tokens: 300, reasoning_tokens: 0 }, cost: 0.02, duration_ms: 1, tool_calls: 2, files: 0, added: 0, removed: 0, usage_known: true },
  { type: 'turn', id: 'tn2', at: 6, reason: 'finished', usage: { prompt_tokens: 800, completion_tokens: 200, reasoning_tokens: 0 }, cost: 0.03, duration_ms: 1, tool_calls: 0, files: 0, added: 0, removed: 0, usage_known: true },
];

const state: SessionState = { ...emptySession(info), items };
const PNG = 'data:image/png;base64,iVBORw0KGgo=';
const input = (images = new Map<string, string>()): ExportInput => ({
  state,
  words: { user: 'You', assistant: 'Henia', tools: 'Tools', project: 'Project', models: 'Models', created: 'Started', exported: 'Exported', tokensIn: 'In', tokensOut: 'Out', cost: 'Cost', turns: 'Turns', error: 'Error', thinking: 'Thinking', output: 'Output', image: 'Picture', generator: 'Exported from Henia' },
  images,
  fmtDate: () => 'DATE',
  fmtNumber: (n) => String(n),
  fmtCost: (n) => `$${n.toFixed(2)}`,
  now: 10,
});

describe('export', () => {
  it('sums tokens and cost over turns and names the models', () => {
    expect(totals(state)).toEqual({ models: ['gpt-x'], tokensIn: 2000, tokensOut: 500, cost: 0.05, turns: 2 });
    expect(imagePaths(state)).toEqual(['C:/out/cat.png']);
  });

  it('writes Markdown with the metadata, the messages and folded tool calls', () => {
    const md = toMarkdown(input(new Map([['C:/out/cat.png', PNG]])));
    expect(md).toContain('# Fix the <cart> bug');
    expect(md).toContain('- **Cost:** $0.05');
    expect(md).toContain('## You');
    expect(md).toContain('<details><summary>Run: pytest</summary>');
    expect(md).toContain('1 failed');
    expect(md).toContain(`![Picture](${PNG})`);
  });

  it('writes one HTML page with everything escaped, no scripts and folded tool calls', () => {
    const html = toHtml(input(new Map([['C:/out/cat.png', PNG]])));
    expect(html.startsWith('<!doctype html>')).toBe(true);
    expect(html).not.toMatch(/<script/i);
    expect(html).toContain('&lt;script&gt;alert(1)&lt;/script&gt;');
    expect(html).toContain('<title>Fix the &lt;cart&gt; bug</title>');
    expect(html).toContain('<details class="tool"><summary><b>Run</b>pytest</summary>');
    expect(html).toContain(`<img alt="Picture" src="${PNG}">`);
    expect(html).toContain("default-src 'none'");
    expect(html).toContain('<b>now</b>');
    expect(html).toContain('&lt;/code&gt;');
  });

  it('names a picture it could not read instead of linking it, and refuses odd data URLs', () => {
    expect(toHtml(input())).toContain('Picture: C:/out/cat.png');
    expect(toHtml(input(new Map([['C:/out/cat.png', 'javascript:alert(1)']])))).not.toContain('javascript:');
  });

  it('keeps link targets to http and makes a safe file name', () => {
    expect(markdownHtml('[x](javascript:alert(1))')).not.toContain('href="javascript');
    expect(fileName('Fix: the <cart>/bug?', 'html')).toBe('Fix-the-cart-bug.html');
    expect(fileName('***', 'md')).toBe('session.md');
  });
});
