// Изолированный production UI regression с явно заданным host fixture.
import { createRoot } from 'react-dom/client';
import { FilesPane } from '../components/FilesPane';
import { DocumentPane } from '../components/DocumentPane';
import { Markdown } from '../components/Markdown';
import { useApp } from '../state/store';
import { usePreview } from '../lib/artifacts';
import { spaceClient } from '../lib/spaceClient';

const root = '/home/dev/projects/office-fixture';
const space = '0123456789abcdef0123456789abcdef';
const channel = '01234567-0123-0123-0123-012345678901';
if (!spaceClient) {
  const frame = document.createElement('iframe');
  frame.title = 'Office fixture';
  frame.style.cssText = 'width:100%;height:900px';
  frame.src = `?space=${space}&channel=${channel}`;
  document.body.append(frame);
  addEventListener('message', (event) => {
    const data = event.data;
    if (event.source !== frame.contentWindow || data.channel !== channel || data.space_id !== space) return;
    if (data.type === 'edit') {
      // The editor fixture: an in-memory workspace with the bridge's rules and hash check.
      const NL = String.fromCharCode(10);
      const hash = (text: string) => `${text.length.toString(16).padStart(8, '0')}${[...text].reduce((h, c) => (h * 31 + c.charCodeAt(0)) >>> 0, 7).toString(16).padStart(8, '0')}`.padEnd(64, '0');
      const files = ((window as unknown as { __fixture?: Record<string, string> }).__fixture ??= {
        '.env': ['API_TOKEN=s3cret-value', 'DEBUG=true', '# comment line', 'export PORT=8080', ''].join(NL),
        'docs/MOBILE-APP.md': ['# Mobile application', '', 'Office document fixture.'].join(NL),
      });
      let result: unknown;
      let error: string | undefined;
      if (data.project !== root) error = 'Unauthorized project';
      else if (data.action === 'list') {
        const names = new Map<string, boolean>();
        for (const f of Object.keys(files)) { const [first, ...rest] = f.split('/'); names.set(first, rest.length > 0); }
        result = { scope: 2, truncated: false, files: [...names].map(([name, is_dir]) => ({ name, is_dir })) };
      } else if (data.action === 'read') {
        if (!(data.path in files)) error = 'file not found'; else result = { scope: 2, data: files[data.path], eol: 'lf', bom: false, size: files[data.path].length, hash: hash(files[data.path]) };
      } else if (data.action === 'write') {
        if ((data.path in files) === data.create) error = data.create ? 'file already exists' : 'file not found';
        else if (!data.create && hash(files[data.path]) !== data.expected_hash) error = 'file changed on disk: read it again before saving';
        else { files[data.path] = data.data; result = { scope: 2, hash: hash(data.data), size: data.data.length }; }
      } else if (data.action === 'mkdir') result = { scope: 2, created: true };
      frame.contentWindow!.postMessage({ ...data, result, error }, location.origin);
      return;
    }
    if (data.type !== 'files') return;
    let result;
    let error;
    if (new URLSearchParams(location.search).has('old')) error = 'Update the Office Python bridge for protected document access.';
    else if (data.project !== root) error = 'Unauthorized project';
    else if (data.read) {
      if (data.path === 'docs/MOBILE-APP.md') result = { scope: 1, data: '# Mobile application\n\nOffice document fixture.' };
      else error = 'FileNotFoundError';
    } else result = { scope: 1, files: data.path === '' ? [{ name: 'docs', is_dir: true }] : [{ name: 'MOBILE-APP.md', is_dir: false }] };
    frame.contentWindow!.postMessage({ ...data, result, error }, location.origin);
  });
} else {
  useApp.setState({ projectPath: root, activeId: null });
  function Regression() {
    const ref = usePreview((state) => state.document);
    return <>
      <Markdown text={'Saved `docs/MOBILE-APP.md`. [Document](docs/MOBILE-APP.md) [Missing](docs/missing.md)'} />
      <FilesPane />
      {ref && <DocumentPane document={ref} />}
    </>;
  }
  createRoot(document.getElementById('root')!).render(<Regression />);
}
