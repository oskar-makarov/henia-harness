// Production-компоненты с управляемыми fixture ack, без подключения к живому core.
import { createRoot } from 'react-dom/client';
import { Composer } from '../components/Composer';
import { Picture } from '../components/Widgets';
import { useApp } from '../state/store';
import { emptySession } from '../state/reducer';
import { transport } from '../transport';
import '../styles/tokens.css';
import '../styles/ds.css';
import '../styles/app.css';

const api = { reads: [] as string[], created: [] as string[], revoked: [] as string[], sends: [] as string[], saveAck: () => {}, sendAck: () => {}, hideComposer: () => {} };
Object.assign(window, { imageFixture: api });
const create = URL.createObjectURL.bind(URL), revoke = URL.revokeObjectURL.bind(URL);
URL.createObjectURL = (blob) => { const url = create(blob); api.created.push(url); return url; };
URL.revokeObjectURL = (url) => { api.revoked.push(url); revoke(url); };
const original = transport.request.bind(transport);
transport.request = (async (command, options) => {
  if (command.type === 'ReadImage') {
    api.reads.push(command.path);
    return { type: 'ImageData', data_url: 'data:image/svg+xml,' + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="120" height="80"><rect width="120" height="80" fill="green"/></svg>') };
  }
  if (command.type === 'SaveAttachment') return new Promise<unknown>((resolve, reject) => {
    const abort = () => reject(new DOMException('Cancelled', 'AbortError'));
    options?.signal?.addEventListener('abort', abort, { once: true });
    api.saveAck = () => { options?.signal?.removeEventListener('abort', abort); resolve({ type: 'Attachment', path: `/fixture/${command.name}` }); };
  });
  return original(command, options);
}) as typeof transport.request;
const { sessions } = await original({ type: 'ListSessions' });
const summary = { ...sessions[0], model: 'fixture-model', state: 'idle' as const, relay: null };
useApp.setState({ activeId: summary.id, sessions: { [summary.id]: emptySession(summary) }, projectPath: summary.project_path,
  send: async (text) => { api.sends.push(text); return new Promise<boolean>((resolve) => { api.sendAck = () => resolve(true); }); },
});
const root = createRoot(document.getElementById('root')!);
const render = (composer = true) => root.render(<>
  {composer && <section style={{ position: 'fixed', inset: '0 0 auto', height: 320, zIndex: 5, background: '#fff' }}><Composer onResize={() => {}} /></section>}
  <div style={{ height: 10000 }} />
  {Array.from({ length: 500 }, (_, i) => <div key={i} data-history={i} style={{ height: 220 }}><div className={i % 2 ? 'shot-pic app-pic' : 'shot-pic'} style={{ width: 300 }}><Picture path={`/fixture/history-${i}.png`} alt={String(i)} /></div></div>)}
</>);
api.hideComposer = () => render(false);
render();
