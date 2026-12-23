// `?attention`: invented sessions of several projects that wait for the user in every way
// the queue knows, for the showcase.
import type { SessionInfo } from '../protocol/types';
import type { MockSession } from './mock';
import { DEMO_QUESTIONS } from './scenarios';

const LEDGER = 'C:\\dev\\ledger';
const MAPS = 'C:\\dev\\trail-maps';

/** The open questions, by session. */
export const attentionQuestions = () => ({ 'demo-42': [DEMO_QUESTIONS[1]], 'demo-43': [DEMO_QUESTIONS[0]] });

/** Requests asked in the history: answered without a script behind them. */
export const ATTENTION_REQUESTS = new Set(['attn-delete']);

export function attentionSessions(make: (n: number, title: string, state: SessionInfo['state'], updated_at: number, history: MockSession['history'], live?: MockSession['live']) => MockSession): MockSession[] {
  const ago = (minutes: number) => Date.now() - minutes * 60_000;
  const at = (session: MockSession, more: Partial<SessionInfo>): MockSession => ({ ...session, info: { ...session.info, ...more } });
  return [
    at(make(40, 'Export invoices as PDF', 'waiting_for_user', ago(9), [async (c) => c.user('Add the PDF export and render the samples.')], async (c) => {
      await c.tool('shell', { command: 'python scripts/render_samples.py --out samples' }, { kind: 'command', output: '6 samples written', exit_code: 0, timed_out: false, truncated: false }, 400);
      await c.say('The export works, the samples are in place.');
      await c.finish();
    }), { project_path: LEDGER }),
    at(make(41, 'Clean up the old tile cache', 'waiting_for_user', ago(6), [async (c) => {
      c.user('The old tiles are not used any more. Remove them.');
      c.emit({ type: 'PermissionRequested', request: {
        request_id: 'attn-delete', call_id: 'attn-c1', tool: 'shell', kind: 'command', command: 'Remove-Item -Recurse -Force tiles\\v1', path: null, can_always: true, title: null,
        removal: { targets: ['tiles\\v1'], files: 4180, bytes: 912_000_000, unrecoverable: 37, links: [], history: false, unknown: false, truncated: false },
      } });
    }]), { project_path: MAPS }),
    at(make(42, 'Move the reports to the new store', 'waiting_for_user', ago(3), [async (c) => c.user('Move the reports over and tidy up.')]), { open_questions: 1 }),
    at(make(43, 'Compare the two date formats', 'running', ago(12), [async (c) => c.user('Check how the export writes dates.')]), { project_path: LEDGER, open_questions: 1 }),
    at(make(44, 'Round the totals the same way everywhere', 'done', ago(20), [async (c) => { c.user('Use one rounding rule.'); await c.say('All totals now use banker’s rounding.'); await c.finish(); }]), { project_path: LEDGER, unseen: { at: ago(20), outcome: 'failed' } }),
    at(make(45, 'Draw contour lines at 10 m', 'done', ago(34), [async (c) => { c.user('Draw contour lines every 10 m.'); await c.say('Contour lines are drawn every 10 m.'); await c.finish(); }]), { project_path: MAPS, unseen: { at: ago(34), outcome: 'passed' } }),
    at(make(46, 'Explain the import format', 'done', ago(51), [async (c) => { c.user('Explain the import format.'); await c.say('Each line is one entry: date, account, amount.'); await c.finish(); }]), { unseen: { at: ago(51) } }),
  ];
}
