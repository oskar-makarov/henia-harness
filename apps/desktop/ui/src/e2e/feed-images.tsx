import { createRoot } from 'react-dom/client';
import { Feed } from '../components/Feed';
import { useApp } from '../state/store';
import { emptySession, reduce } from '../state/reducer';
import { transport } from '../transport';
import '../styles/tokens.css';
import '../styles/ds.css';
import '../styles/app.css';

const pending: (() => void)[] = [];
const original = transport.request.bind(transport);
transport.request = (async (command, options) => {
  if (command.type === 'ReadImage') return new Promise<unknown>(resolve => pending.push(() => resolve({ type: 'ImageData',
    data_url: 'data:image/svg+xml,' + encodeURIComponent('<svg xmlns="http://www.w3.org/2000/svg" width="360" height="80"><rect width="360" height="80" fill="green"/></svg>') })));
  return original(command, options);
}) as typeof transport.request;
const { sessions } = await original({ type: 'ListSessions' });
const summary = { ...sessions[0], state: 'running' as const };
let state = emptySession(summary);
for (let i = 0; i < 30; i++) state.items.push({ type: 'user', id: 'user-' + i, text: 'Message ' + i, at: i });
const push = () => {
  useApp.setState({ activeId: summary.id, summaries: [summary], sessions: { [summary.id]: state }, projectPath: summary.project_path });
};
let next = 0;
Object.assign(window, { feedFixture: {
  image: () => {
    const id = 'image-' + next++;
    state = reduce(state, { type: 'ToolCallStarted', message_id: 'agent', call_id: id, name: 'generate_image', arguments: '{}', title: null, kind: null }, Date.now());
    state = reduce(state, { type: 'ToolCallFinished', call_id: id, is_error: false, result: { kind: 'images', request: null,
      images: [{ path: '/fixture/' + id + '.png', provider_id: 'fixture', model: 'fixture', width: 360, height: 80, format: 'png', elapsed_ms: 1, cost_usd: null, blurred: false }] } }, Date.now());
    push();
  },
  resolveImages: () => pending.splice(0).forEach(resolve => resolve()),
  loading: () => useApp.setState({ historyPaging: { [summary.id]: { cursor: 'older', loading: true, refs: [], version: 1, error: false, updateRequired: false, refreshRequired: false, livePending: false } } }),
} });
push();
createRoot(document.getElementById('root')!).render(<div style={{ height: '100vh', display: 'flex', position: 'relative' }}><Feed /></div>);
