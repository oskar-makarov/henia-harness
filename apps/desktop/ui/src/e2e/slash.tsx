import { createRoot } from 'react-dom/client';
import { Composer } from '../components/Composer';
import { installBuiltins } from '../lib/builtins';
import { registerSource, type AppCommand } from '../lib/commands';
import { setDraft } from '../lib/workspace';
import { useApp } from '../state/store';
import { emptySession } from '../state/reducer';
import { transport, remoteClient, setRemoteTransport } from '../transport';
import { MockTransport } from '../transport/mock';
import type { Skill } from '@protocol/Skill';
import '../styles/tokens.css';
import '../styles/ds.css';
import '../styles/app.css';

// Реальные Composer, builtins и skill filter; управляются только ответы core.
const params = new URLSearchParams(location.search);
const engine = params.get('engine') ?? 'api';
const pending: (() => void)[] = [];
const api = { sends: [] as string[], errors: [] as string[], skills: [] as Skill[], releaseSkills: (index = 0) => pending[index]?.(), reload: () => {}, remoteClient };
Object.assign(window, { slashFixture: api });
if (remoteClient) setRemoteTransport(new MockTransport());
const skill = (id: string, name: string, enabled = true): Skill => ({ id, name, enabled, description: 'Fixture skill', path: `/fixture/${id}/SKILL.md`, source: 'external', tokens: 10, files: 0, imported_from: engine });
api.skills = params.has('empty') ? [] : [skill('pdf', 'pdf'), skill('off', 'disabled', false), skill('collision', 'new')];
const original = transport.request.bind(transport);
transport.request = (async (command, options) => {
  if (command.type === 'ListSkills') {
    if (remoteClient) throw new Error('Not allowed from the network: settings, keys and rules change only on the computer.');
    const skills = [...api.skills];
    if (params.has('delay')) return new Promise<unknown>((resolve) => { pending.push(() => resolve({ type: 'Skills', skills })); });
    return { type: 'Skills', skills };
  }
  if (command.type === 'ListMcpServers') return new Promise(() => {});
  return original(command, options);
}) as typeof transport.request;
const { sessions } = await original({ type: 'ListSessions' });
const summary = { ...sessions[0], model: 'fixture-model', state: 'idle' as const, relay: null,
  engine: { ...sessions[0].engine, kind: engine === 'api' ? 'henia' as const : 'agent' as const, agent_id: engine === 'api' ? null : engine, agent_name: engine, options: [] },
};
setDraft(summary.id, '');
useApp.setState({ view: 'session', activeId: summary.id, sessions: { [summary.id]: emptySession(summary) }, projectPath: summary.project_path,
  send: async (text) => { api.sends.push(text); return true; }, fail: (error) => { api.errors.push(String(error)); },
});
installBuiltins();
let off = () => {};
api.reload = () => { off(); off = registerSource('fixture.refresh', () => [] as AppCommand[]); };
createRoot(document.getElementById('root')!).render(<main className="main" style={{ height: '100dvh' }}><header>{'/'}</header><div className="feed" /><Composer onResize={() => {}} /></main>);
