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
    if (event.source !== frame.contentWindow || data.channel !== channel || data.space_id !== space || data.type !== 'files') return;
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
