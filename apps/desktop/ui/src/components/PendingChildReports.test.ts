import { beforeEach, describe, expect, it, vi } from 'vitest';
import { isValidElement, type ReactElement, type ReactNode } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import type { SessionState } from '../state/reducer';
import { t } from '../i18n';
import { PendingChildReports } from './PendingChildReports';
import { ChildReportCard } from './ChildReportCard';
import { Composer } from './Composer';

const harness = vi.hoisted(() => ({
  open: vi.fn(), sendNow: vi.fn(), editQueued: vi.fn(), cancelQueued: vi.fn(), setState: vi.fn(),
  send: vi.fn(), sendTextNow: vi.fn(), stop: vi.fn(),
  queued: [] as SessionState['queued'],
}));
vi.mock('react', async (original) => ({
  ...await original<typeof import('react')>(),
  useRef: (value: unknown) => ({ current: value }),
  useState: (value: unknown) => [typeof value === 'function' ? value() : value, harness.setState],
  useEffect: () => {}, useLayoutEffect: () => {}, useCallback: (callback: unknown) => callback,
}));
vi.mock('../state/store', () => ({
  useApp: Object.assign((selector: (state: unknown) => unknown) => selector({ activeId: 'parent', projectPath: '/project' }), { getState: () => harness }),
  useActive: (selector: (state: unknown) => unknown) => selector({
    queued: harness.queued, busy: true, summary: { state: 'running', model: 'model', engine: { kind: 'agent' } },
  }),
}));
vi.mock('./ui', () => ({ Icon: () => null, Elapsed: () => null, Menu: () => null, useNow: () => 0 }));
vi.mock('../transport', () => ({ remoteClient: true, isDesktop: false, transport: { request: vi.fn() } }));
vi.mock('../lib/workspace', () => ({ loadWorkspace: () => ({ drafts: {}, attachments: {} }), saveWorkspace: vi.fn(), setDraft: vi.fn() }));
vi.mock('./SlashMenu', () => ({ useSlash: () => ({ menu: null, aria: {}, runTyped: () => false }) }));
vi.mock('./WindowControls', () => ({ isMac: false }));

function reports(count: number): SessionState['queued'] {
  return Array.from({ length: count }, (_, index) => ({
    queue_id: `report-${index}`, state: 'queued', text: `Full report ${index}: <script>task data</script>`,
    origin: { kind: 'child_report', child_session_id: 'same-child', title: `Progress ${index}`, status: 'running' },
  }));
}

beforeEach(() => { vi.clearAllMocks(); harness.queued = []; });

function elements(node: ReactNode): ReactElement<Record<string, unknown>>[] {
  if (Array.isArray(node)) return node.flatMap(elements);
  if (!isValidElement<Record<string, unknown>>(node)) return [];
  return [node, ...elements(node.props.children as ReactNode)];
}

describe('pending child reports', () => {
  it('renders the full internal list without a separate disclosure or heading', () => {
    const inputs = reports(6);
    inputs[5].text += `${'detail '.repeat(1000)}END OF FULL BODY`;
    const html = renderToStaticMarkup(PendingChildReports({ reports: inputs }));
    expect(html).toMatch(/^<div class="pending-child-reports-list"/);
    expect(html).not.toContain(' open');
    expect(html).not.toContain('class="num"');
    expect(html.match(/role="listitem"/g)).toHaveLength(6);
    expect(html.split(t('queue.state.queued'))).toHaveLength(7);
    expect(html).toContain('&lt;script&gt;task data&lt;/script&gt;');
    expect(html).toContain('END OF FULL BODY');
    expect(html).not.toContain(t('queue.sendNow'));
    expect(harness.open).not.toHaveBeenCalled();
  });

  it('does not truncate a large queue or merge different updates from the same child', () => {
    const html = renderToStaticMarkup(PendingChildReports({ reports: reports(60) }));
    expect(html.match(/role="listitem"/g)).toHaveLength(60);
    expect(html).toContain('Full report 0:');
    expect(html).toContain('Full report 59:');
  });

  it('includes existing legacy presentation metadata but never overrides explicit user origin', () => {
    const trusted = reports(1)[0];
    const inputs: SessionState['queued'] = [trusted,
      { queue_id: 'legacy', text: 'LEGACY BODY', state: 'queued', report: { kind: 'child_report', child_session_id: 'legacy', title: 'Legacy' } },
      { queue_id: 'user', text: 'USER BODY', state: 'queued', origin: { kind: 'user' }, report: { kind: 'child_report', child_session_id: 'forged', title: 'Forged' } },
      { queue_id: 'unknown', text: 'UNKNOWN LEGACY BODY', state: 'queued' },
    ];
    const html = renderToStaticMarkup(PendingChildReports({ reports: inputs }));
    expect(html.match(/role="listitem"/g)).toHaveLength(2);
    expect(html).toContain('LEGACY BODY');
    expect(html).not.toContain('USER BODY');
    expect(html).not.toContain('UNKNOWN LEGACY BODY');
    expect(inputs).toHaveLength(4);
    expect(PendingChildReports({ reports: inputs.slice(2) })).toBeNull();
  });

  it('offers only navigation to the existing child, without prompt interruption controls', () => {
    const input = reports(1)[0];
    if (input.origin?.kind !== 'child_report') throw new Error('Missing trusted fixture origin');
    const card = ChildReportCard({ report: input.origin, text: input.text });
    const html = renderToStaticMarkup(PendingChildReports({ reports: [input] }));
    expect(html.match(/<button/g)).toHaveLength(1);
    expect(html).toContain(t('review.openSession'));
    card.props.children[1].props.onClick();
    expect(harness.open).toHaveBeenCalledExactlyOnceWith('same-child');
  });

  it('renders nothing after queued reports have been consumed', () => {
    expect(PendingChildReports({ reports: [] })).toBeNull();
    expect(PendingChildReports({ reports: reports(1).map(input => ({ ...input, state: 'delivered' })) })).toBeNull();
  });
});

describe('Composer report separation', () => {
  it('moves only recognized legacy pending reports out of Composer and keeps explicit user input ordinary', () => {
    const report = { kind: 'child_report', child_session_id: 'legacy', title: 'Legacy' } as const;
    harness.queued = [
      { queue_id: 'derived', text: 'DERIVED LEGACY', state: 'queued', report },
      { queue_id: 'explicit-user', text: 'EXPLICIT USER', state: 'queued', origin: { kind: 'user' }, report },
      { queue_id: 'unknown', text: 'UNKNOWN LEGACY', state: 'queued' },
    ];
    const queue = elements(Composer({ onResize: vi.fn() })).find(element => element.props.role === 'list');
    const entries = queue?.props.children as ReactElement<Record<string, unknown>>[];
    expect(entries.map(entry => entry.props.queueId)).toEqual(['explicit-user', 'unknown']);
    const renderEntry = entries[0].type as (props: Record<string, unknown>) => ReactNode;
    const rendered = elements(renderEntry(entries[0].props));
    expect(rendered.find(element => element.type === ChildReportCard)).toBeUndefined();
    expect(rendered.filter(element => element.type === 'button')).toHaveLength(3);
    expect(harness.queued).toHaveLength(3);
  });
  it('keeps user SendNow/edit/remove actions and numbering while six reports stay outside input', () => {
    const user = { queue_id: 'user', text: 'USER INPUT', state: 'queued', origin: { kind: 'user' } } as const;
    harness.queued = [...reports(6), user];
    const tree = Composer({ onResize: vi.fn() });
    const queue = elements(tree).find(element => element.props.role === 'list');
    expect(queue?.props['aria-label']).toBe(t('queue.title', { count: 1 }));
    const entries = queue?.props.children as ReactElement<Record<string, unknown>>[];
    expect(entries).toHaveLength(1);
    expect(entries[0].props).toMatchObject({ queueId: 'user', text: 'USER INPUT', position: 1 });
    const renderEntry = entries[0].type as (props: Record<string, unknown>) => ReactNode;
    const buttons = elements(renderEntry(entries[0].props)).filter(element => element.type === 'button');
    (buttons.find(button => button.props.className === 'q-now')?.props.onClick as () => void)();
    (buttons.find(button => button.props['aria-label'] === t('queue.edit'))?.props.onClick as () => void)();
    (buttons.find(button => button.props['aria-label'] === t('queue.remove'))?.props.onClick as () => void)();
    expect(harness.sendNow).toHaveBeenCalledExactlyOnceWith('user');
    expect(harness.setState).toHaveBeenCalledExactlyOnceWith('USER INPUT');
    expect(harness.cancelQueued).toHaveBeenCalledExactlyOnceWith('user');
    expect(harness.queued).toHaveLength(7);
  });

  it('never interrupts a running prompt for reports and keeps no-origin input in the user queue', () => {
    harness.queued = reports(6);
    expect(elements(Composer({ onResize: vi.fn() })).find(element => element.props.role === 'list')).toBeUndefined();
    renderToStaticMarkup(PendingChildReports({ reports: harness.queued }));
    for (const action of [harness.sendNow, harness.editQueued, harness.cancelQueued, harness.send, harness.sendTextNow, harness.stop]) {
      expect(action).not.toHaveBeenCalled();
    }
    harness.queued = [{ queue_id: 'legacy', text: 'LEGACY INPUT', state: 'queued' }, ...harness.queued];
    const queue = elements(Composer({ onResize: vi.fn() })).find(element => element.props.role === 'list');
    const entries = queue?.props.children as ReactElement<Record<string, unknown>>[];
    expect(entries.map(entry => entry.props.queueId)).toEqual(['legacy']);
  });
});
