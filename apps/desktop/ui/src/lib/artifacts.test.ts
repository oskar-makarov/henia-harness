import { describe, expect, it } from 'vitest';
import type { FeedItem } from '../state/reducer';
import { artifactKind, collectArtifacts, findVersion } from './artifacts';

const reply = (id: string, text: string, streaming = false): FeedItem => ({ type: 'assistant', id, model: 'm', at: 1, first: true, reasoning: '', text, streaming });

describe('artifactKind', () => {
  it('knows the kinds by language and by content', () => {
    expect(artifactKind('html', '<div>hi</div>')).toBe('html');
    expect(artifactKind('', '<!doctype html><p>x')).toBe('html');
    expect(artifactKind('svg', '<svg viewBox="0 0 1 1"/>')).toBe('svg');
    expect(artifactKind('xml', '<?xml version="1.0"?><svg/>')).toBe('svg');
    expect(artifactKind('mermaid', 'graph TD; A-->B')).toBe('mermaid');
    expect(artifactKind('', 'sequenceDiagram\n A->>B: hi')).toBe('mermaid');
    expect(artifactKind('json', '{"$schema":"https://vega.github.io/schema/vega-lite/v5.json","mark":"bar"}')).toBe('vega');
    expect(artifactKind('jsx', 'export default function App() { return <div/> }')).toBe('react');
    expect(artifactKind('tsx', 'function Card() { return <b/> }')).toBe('react');
    expect(artifactKind('markdown', '# Report')).toBe('markdown');
    expect(artifactKind('md', '# Report')).toBe('markdown');
    expect(artifactKind('text', 'plain report')).toBe('text');
    expect(artifactKind('txt', 'plain report')).toBe('text');
  });
  it('leaves ordinary code alone', () => {
    expect(artifactKind('rust', 'fn main() {}')).toBeNull();
    expect(artifactKind('json', '{"a":1}')).toBeNull();
    expect(artifactKind('json', '{"$schema":"https://vega.github.io/schema/vega-lite/v5.json", broken')).toBeNull();
    expect(artifactKind('js', 'console.log(1)')).toBeNull();
    expect(artifactKind('html', '   ')).toBeNull();
  });
});

describe('collectArtifacts', () => {
  it('makes versions of blocks with the same title and skips a reply still streaming', () => {
    const items = [
      reply('a', '```html page.html\n<p>1</p>\n```\n\n```mermaid\ngraph TD; A-->B\n```'),
      reply('b', '```html page.html\n<p>2</p>\n```'),
      reply('c', '```html page.html\n<p>3</p>\n```', true),
    ];
    const list = collectArtifacts(items);
    expect(list.map((a) => [a.key, a.versions.length])).toEqual([
      ['title:page.html', 2],
      ['mermaid:1', 1],
    ]);
    expect(findVersion(list, 'b:0')).toMatchObject({ index: 1 });
  });
});
