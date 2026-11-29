import { createContext, memo, useContext, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import { parseBlocks, parseInline, type Block } from '../lib/markdown';
import { t } from '../i18n';
import { CopyButton, Icon } from './ui';
import { artifactKind } from '../lib/artifacts';
import { remoteClient } from '../transport';
import { documentPath, inlineDocumentPath } from '../lib/documentLinks';
import { documentKind, openDocument, type DocumentRef } from '../lib/documents';
import { openPreview } from '../lib/openPreview';

const LANG_NAMES: Record<string, string> = {
  rust: 'Rust', ts: 'TypeScript', typescript: 'TypeScript', js: 'JavaScript', javascript: 'JavaScript', json: 'JSON',
  bash: 'Shell', sh: 'Shell', python: 'Python', toml: 'TOML', yaml: 'YAML', go: 'Go', sql: 'SQL', css: 'CSS', html: 'HTML',
};

export const DocumentLinkContext = createContext<DocumentRef | undefined>(undefined);

/** References in a finished answer are actions; the reader checks file existence on open. */
export function DocumentCards({ text }: { text: string }) {
  const document = useContext(DocumentLinkContext);
  const paths = useMemo(() => [...new Set(parseBlocks(text).filter((b) => b.t !== 'code').flatMap((b) =>
    parseInline(b.raw).flatMap((n) => {
      const path = n.t === 'code' ? inlineDocumentPath(n.text) : n.t === 'a' ? documentPath(n.href) : null;
      return path && documentKind(path) !== 'unsupported' ? [path] : [];
    }),
  ))], [text]);
  return <>{paths.map((path) => <div key={path} className="tool k-sky">
    <button type="button" className="tool-h" onClick={() => openDocument(path, document)}>
      <span className="tool-ic"><Icon name="file" /></span>
      <span className="tool-t mono trunc">{path}</span>
      <span className="tool-m"><Icon name="eye" size="sm" /></span>
    </button>
  </div>)}</>;
}

export function InlineText({ text }: { text: string }): ReactNode {
  const document = useContext(DocumentLinkContext);
  return parseInline(text).map((n, i) => {
    if (n.t === 'code') return inlineDocumentPath(n.text)
      ? <button key={i} type="button" className="doc-link" title={n.text} onClick={() => openDocument(n.text, document)}><code>{n.text}</code></button>
      : <code key={i}>{n.text}</code>;
    if (n.t === 'b') return <b key={i}><InlineText text={n.text} /></b>;
    if (n.t === 'i') return <em key={i}><InlineText text={n.text} /></em>;
    if (n.t === 'a' && documentPath(n.href)) return <button key={i} type="button" className="doc-link" title={n.href} onClick={() => openDocument(n.href, document)}>{n.text}</button>;
    if (n.t === 'a') return <a key={i} href={n.href} target="_blank" rel="noreferrer">{n.text}</a>;
    return n.text;
  });
}

/** Highlights once the block comes near the viewport, so a long feed does not pay for hidden code. */
function useHighlight(code: string, lang: string) {
  const ref = useRef<HTMLPreElement>(null);
  const [seen, setSeen] = useState(false);
  const [html, setHtml] = useState<{ code: string; html: string | null } | null>(null);

  useEffect(() => {
    const io = new IntersectionObserver(
      (entries) => {
        if (entries.some((e) => e.isIntersecting)) {
          setSeen(true);
          io.disconnect();
        }
      },
      { rootMargin: '50%' },
    );
    io.observe(ref.current!);
    return () => io.disconnect();
  }, []);

  useEffect(() => {
    if (!seen || !lang) return;
    let live = true;
    void import('../lib/highlight').then((m) => live && setHtml({ code, html: m.highlight(code, lang) }));
    return () => {
      live = false;
    };
  }, [seen, code, lang]);

  return { ref, html: html && html.code === code ? html.html : null };
}

export const CodeBlock = memo(function CodeBlock({ code, lang, title, preview = true }: { code: string; lang: string; title: string; preview?: boolean }) {
  const { ref, html } = useHighlight(code, lang);
  const document = useContext(DocumentLinkContext);
  const name = LANG_NAMES[lang] ?? lang;
  return (
    <div className="code nest">
      <div className="code-h">
        <span className="mono trunc">{title || name || t('code.plain')}</span>
        <span className="grow" />
        {title && <span>{name}</span>}
        {preview && !remoteClient && !document && artifactKind(lang, code) && (
          <button type="button" className="btn btn-ghost btn-sm pv-open" onClick={() => openPreview(code)}>
            <Icon name="eye" size="sm" />{t('preview.open')}
          </button>
        )}
        <CopyButton text={code} label={t('code.copy')} />
      </div>
      {/* highlight.js escapes the source, its output holds only its own span tags */}
      {html ? <pre ref={ref} className="scroll" dangerouslySetInnerHTML={{ __html: html }} /> : <pre ref={ref} className="scroll">{code}</pre>}
    </div>
  );
});

const caretEl = <span className="caret" />;

const TextBlock = memo(function TextBlock({ block, caret }: { block: Block; caret: boolean }) {
  const tail = caret ? caretEl : null;
  switch (block.t) {
    case 'h':
      return <h5><InlineText text={block.text} />{tail}</h5>;
    case 'p':
      return <p><InlineText text={block.text} />{tail}</p>;
    case 'ul':
    case 'ol': {
      const List = block.t;
      return (
        <List>
          {block.items.map((item, i) => (
            <li key={i}><InlineText text={item} />{i === block.items.length - 1 && tail}</li>
          ))}
        </List>
      );
    }
    default:
      return null;
  }
}, (a, b) => a.block.raw === b.block.raw && a.caret === b.caret);

const Table = memo(function Table({ block }: { block: Extract<Block, { t: 'table' }> }) {
  return (
    <div className="box nest scroll md-table">
      <table className="tbl">
        <thead>
          <tr>{block.head.map((h, i) => <th key={i}><InlineText text={h} /></th>)}</tr>
        </thead>
        <tbody>
          {block.rows.map((row, r) => (
            <tr key={r}>{row.map((c, i) => <td key={i}><InlineText text={c} /></td>)}</tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}, (a, b) => a.block.raw === b.block.raw);

/**
 * Text blocks are grouped into prose sections, code and tables stand apart as cards.
 * Blocks are memoized by their source, so a streaming delta re-renders only the last one.
 */
export const Markdown = memo(function Markdown({ text, streaming = false, preview = true }: { text: string; streaming?: boolean; preview?: boolean }) {
  const blocks = useMemo(() => parseBlocks(text), [text]);
  const sections: ReactNode[] = [];
  let prose: ReactNode[] = [];
  const flush = () => {
    // An agent answers in the language it is spoken to, so its text takes its own direction.
    if (prose.length) sections.push(<div className="prose" dir="auto" key={`p${sections.length}`}>{prose}</div>);
    prose = [];
  };
  blocks.forEach((b, i) => {
    const last = streaming && i === blocks.length - 1;
    if (b.t === 'code') {
      flush();
      sections.push(<CodeBlock key={`c${i}`} code={b.code} lang={b.lang} title={b.title} preview={preview} />);
    } else if (b.t === 'table') {
      flush();
      sections.push(<Table key={`t${i}`} block={b} />);
    } else {
      prose.push(<TextBlock key={i} block={b} caret={last} />);
    }
  });
  flush();
  return <>{sections}</>;
});
