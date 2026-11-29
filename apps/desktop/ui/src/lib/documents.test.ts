import { beforeEach, describe, expect, it, vi } from 'vitest';
import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';

const app = vi.hoisted(() => ({
  activeId: 'a' as string | null, projectPath: 'C:/project',
  sessions: { a: { summary: { project_path: 'C:/project' } } },
  setPanel: vi.fn(), theme: 'dark',
}));
vi.mock('../state/store', () => ({
  useApp: Object.assign((selector: (state: typeof app) => unknown) => selector(app), { getState: () => app }),
  useActive: () => [],
}));
vi.mock('../transport', () => ({ isDesktop: false, remoteClient: false }));
vi.mock('../i18n', () => ({ t: (key: string) => key }));
vi.mock('./media', () => ({ mediaBlob: vi.fn() }));
import { documentPath, inlineDocumentPath, resolveDocumentPath } from './documentLinks';
import { documentKind, documentText, openDocument } from './documents';
import { parseInline } from './markdown';
import { usePreview } from './artifacts';
import { DocumentCards, InlineText } from '../components/Markdown';

it('offers one card for repeated document references, excluding web links and code blocks', () => {
  const markup = renderToStaticMarkup(createElement(DocumentCards, { text: 'Saved `docs/MOBILE-APP.md`. [Document](docs/MOBILE-APP.md) [Web](https://example.com/report.pdf)\n\n```sh\ncat docs/hidden.md\n```' }));
  expect(markup.match(/class="tool k-sky"/g)).toHaveLength(1);
  expect(markup).toContain('docs/MOBILE-APP.md');
  expect(markup).not.toContain('hidden.md');
  expect(markup).not.toContain('example.com');
});
import { Frame } from '../components/PreviewPane';

beforeEach(() => {
  app.activeId = 'a';
  app.setPanel.mockClear();
  usePreview.setState({ key: null, version: null, document: null });
});

describe('file references from replies', () => {
  it.each(['/help', '/new', '/model'])('keeps ambiguous slash command %s as code', (command) => {
    expect(inlineDocumentPath(command)).toBeNull();
    const markup = renderToStaticMarkup(createElement(InlineText, { text: `Use \`${command}\`.` }));
    expect(markup).toContain(`<code>${command}</code>`);
    expect(markup).not.toContain('doc-link');
    expect(documentPath(command)).toBe(command);
    expect(renderToStaticMarkup(createElement(InlineText, { text: `[help](${command})` }))).toContain('class="doc-link"');
  });
  it.each(['/README', '/LICENSE', '/root/report.md', 'docs/report.md', 'file.ts'])('preserves inline document %s', (path) => {
    expect(inlineDocumentPath(path)).toBe(path);
    expect(renderToStaticMarkup(createElement(InlineText, { text: `\`${path}\`` }))).toContain('class="doc-link"');
  });
  it('renders saved inline-code documents as openable links and keeps code expressions as code', () => {
    const markup = renderToStaticMarkup(createElement(InlineText, { text: 'Saved `docs/MOBILE-APP.md` and `const x = 1`.' }));
    expect(markup).toContain('class="doc-link" title="docs/MOBILE-APP.md"');
    expect(markup).toContain('<code>docs/MOBILE-APP.md</code></button>');
    expect(markup).toContain('<code>const x = 1</code>');
  });
  it.each([
    ['file:///C:/My%20Docs/report.pdf', 'C:/My Docs/report.pdf'],
    ['H:\\reports\\report.pdf:12:3', 'H:\\reports\\report.pdf'],
    ['/tmp/readme.md#L20', '/tmp/readme.md'],
    ['sandbox:/mnt/data/report.pdf', '/mnt/data/report.pdf'],
    ['./docs/report.html', './docs/report.html'],
    ['report.docx', 'report.docx'],
    ['README', 'README'],
    ['report%23one.pdf', 'report#one.pdf'],
  ])('resolves %s', (href, expected) => expect(documentPath(href)).toBe(expected));

  it.each(['javascript:alert(1)', 'data:text/html,x', 'https://example.com/a.pdf', 'mailto:a@b.com', '#title', '//evil/a.pdf', 'file://evil/a.pdf', 'bad%00.txt', 'bad%GG.txt'])('rejects %s', (href) => {
    expect(documentPath(href)).toBeNull();
  });

  it('parses file links but keeps dangerous schemes inert and web links external', () => {
    expect(parseInline('[report](<C:/My Docs/report.pdf>)')).toEqual([{ t: 'a', text: 'report', href: 'C:/My Docs/report.pdf' }]);
    const inline = parseInline('[pdf](./a.pdf) [web](https://example.com) [bad](javascript:evil)');
    expect(inline.filter((n) => n.t === 'a')).toEqual([
      { t: 'a', text: 'pdf', href: './a.pdf' }, { t: 'a', text: 'web', href: 'https://example.com' },
    ]);
    const markup = renderToStaticMarkup(createElement(InlineText, { text: '[pdf](./a.pdf) [web](https://example.com) [bad](javascript:evil)' }));
    expect(markup).toContain('class="doc-link"');
    expect(markup).toContain('href="https://example.com"');
    expect(markup).not.toContain('href="javascript:');
    expect(markup).not.toContain('href="./a.pdf"');
  });

  it('captures the source session and resolves relative references within a document', () => {
    openDocument('./report.pdf');
    expect(usePreview.getState().document).toEqual({ path: 'C:/project/./report.pdf', root: 'C:/project', sessionId: 'a' });
    app.activeId = 'b';
    openDocument('../next.md', { path: 'C:/project/docs/start.md', root: 'C:/project', sessionId: 'a' });
    expect(usePreview.getState().document?.sessionId).toBe('a');
    expect(usePreview.getState().document?.path).toBe('C:/project/docs/../next.md');
    expect(app.setPanel).toHaveBeenLastCalledWith(true, 'preview');
    usePreview.getState().show('title:chart', 0);
    expect(usePreview.getState().document).toBeNull();
    expect(usePreview.getState().key).toBe('title:chart');
    expect(resolveDocumentPath('/tmp/a.pdf', 'C:/project')).toBe('/tmp/a.pdf');
  });
});

describe('honest document previews', () => {
  it.each(['doc', 'docx', 'xls', 'xlsx', 'ppt', 'pptx', 'odt', 'ods', 'odp', 'zip', 'exe'])('leaves %s download-only', (ext) => {
    expect(documentKind(`report.${ext}`)).toBe('unsupported');
  });
  it('recognizes supported document kinds', () => {
    expect(documentKind('/project/README')).toBe('text');
    expect(['PDF', 'md', 'markdown', 'htm', 'html', 'svg', 'txt', 'json', 'csv'].map((ext) => documentKind(`file.${ext}`))).toEqual(['pdf', 'markdown', 'markdown', 'html', 'html', 'svg', 'text', 'text', 'text']);
  });
  it('decodes UTF-8 and refuses binary and invalid encodings', async () => {
    await expect(documentText(new Blob(['Привет\n# Заголовок']))).resolves.toBe('Привет\n# Заголовок');
    await expect(documentText(new Blob(['a\0b']))).rejects.toThrow();
    await expect(documentText(new Blob([new Uint8Array([0xff, 0xfe, 0x61])]))).rejects.toThrow();
  });
  it('keeps active HTML inside the existing opaque-origin sandbox', () => {
    vi.stubGlobal('location', { href: 'http://localhost:5199/' });
    const markup = renderToStaticMarkup(createElement(Frame, { theme: 'dark', version: { id: 'html', source: '<script>parent.secret()</script>', kind: 'html', at: 0 } }));
    expect(markup).toContain('sandbox="allow-scripts"');
    expect(markup).not.toContain('allow-same-origin');
    expect(markup).not.toContain('parent.secret');
    expect(markup).toContain('sandbox.html');
    vi.unstubAllGlobals();
  });
});
