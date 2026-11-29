import { createRoot } from 'react-dom/client';
import { transport, remoteClient, setRemoteTransport } from '../transport';
import { spaceClient } from '../lib/spaceClient';
import { availabilityCore, type Operation } from './availability-core';
import '../styles/tokens.css';
import '../styles/ds.css';
import '../styles/app.css';

localStorage.clear();
localStorage.setItem('henia.locale', 'en');
if (!spaceClient && !new URLSearchParams(location.search).has('showcase')) {
  const core = availabilityCore(remoteClient);
  if (remoteClient) setRemoteTransport(core);
  else Object.assign(transport, core);
}
const request = transport.request.bind(transport);
const calls: Operation[] = [];
let permissionAck: { session: string; request: string; finish?: (fail: boolean) => void } | null = null;
transport.request = (async (command, options) => {
  const call: Operation = { command, outcome: 'pending' };
  calls.push(call);
  try {
    const held = permissionAck;
    const result = command.type === 'ResolvePermission' && held?.session === command.session_id && held.request === command.request_id
      ? await new Promise<{ type: 'Ok' }>((resolve, reject) => { held.finish = (fail) => fail ? reject(Error('Fixture permission ACK failed')) : resolve({ type: 'Ok' }); })
      : await request(command, options);
    call.outcome = 'ok'; return result;
  }
  catch (error) { call.outcome = String(error).includes('Not allowed') ? 'denied' : 'error'; throw error; }
}) as typeof transport.request;
const [{ App }, { useApp }, { allCommands }, { usePalette }] = await Promise.all([
  import('../App'), import('../state/store'), import('../lib/commands'), import('../components/Palette'),
]);
const api = {
  calls, remoteClient, office: !!spaceClient,
  holdPermission: (session: string, request: string) => { if (permissionAck) throw Error('Permission fixture already pending'); permissionAck = { session, request }; },
  finishPermission: (fail: boolean) => { const finish = permissionAck?.finish; if (!finish) throw Error('No permission RPC waiting'); permissionAck = null; finish(fail); },
  commands: async () => (await allCommands()).map((c) => ({ id: c.id, slash: c.slash })),
  state: () => { const s = useApp.getState(); return { id: s.activeId, model: s.activeId ? s.sessions[s.activeId]?.summary.model : null, theme: s.theme, count: s.summaries.length, toast: s.toast }; },
  backend: async () => { const id = useApp.getState().activeId!; return (await transport.request({ type: 'GetSession', session_id: id })).session; },
  reset: () => { calls.length = 0; useApp.setState({ toast: null }); },
  list: () => useApp.getState().showList(),
  palette: () => usePalette.getState().show(),
  report: () => {
    const s = useApp.getState(), id = s.activeId!;
    const session = s.sessions[id];
    useApp.setState({ sessions: { ...s.sessions, [id]: { ...session, items: [...session.items, { type: 'assistant', id: 'fixture-report', model: 'fixture', at: Date.now(), first: true, reasoning: '', text: 'Saved `fixture.txt`.', streaming: false }] } } });
  },
};
Object.assign(window, { availabilityFixture: api, auditStore: useApp });
createRoot(document.getElementById('root')!).render(<App />);
