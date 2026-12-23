import type { ReactElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { beforeEach, describe, expect, it, vi } from 'vitest';
import type { FeedItem } from '../state/reducer';

const harness = vi.hoisted(() => ({
  session: { busy: false, summary: { state: 'error', engine: { agent_id: 'mock', agent_name: 'Mock agent' } } },
  send: vi.fn(), setView: vi.fn(),
}));
vi.mock('react', async (original) => ({ ...await original<typeof import('react')>(), memo: (component: unknown) => component }));
vi.mock('../state/store', () => ({
  useActive: (pick: (s: typeof harness.session) => unknown) => pick(harness.session),
  useApp: Object.assign((pick: (s: typeof harness) => unknown) => pick(harness), {
    getState: () => ({ activeId: 's', sessions: { s: harness.session } }),
  }),
}));
vi.mock('../transport', () => ({}));
vi.mock('../state/children', () => ({}));
vi.mock('../lib/signin', () => ({ isSignInError: (message: string) => message === 'sign in', startSignIn: vi.fn() }));
vi.mock('../i18n', () => ({ t: (key: string, values?: { count?: number }) => values?.count === undefined ? key : `${key}:${values.count}` }));
vi.mock('../i18n/core', () => ({ coreText: (text: string) => text }));
vi.mock('./ui', () => ({ Icon: () => null }));
vi.mock('./Composer', () => ({}));
vi.mock('./Widgets', () => ({}));
vi.mock('./Hardware', () => ({}));
vi.mock('./Quality', () => ({}));
vi.mock('./History', () => ({}));
vi.mock('./Budget', () => ({}));
vi.mock('./Markdown', () => ({}));
vi.mock('./AttachmentCard', () => ({}));
vi.mock('./PickMenu', () => ({}));

import { FeedActions, FeedItemView } from './blocks';

type Element = ReactElement<Record<string, unknown>>;
function card(item: FeedItem): Element {
  const render = FeedItemView as unknown as (props: { item: FeedItem }) => Element;
  const node = render({ item });
  return (node.type as (props: unknown) => Element)(node.props);
}
function buttons(node: unknown): Element[] {
  if (Array.isArray(node)) return node.flatMap(buttons);
  if (!node || typeof node !== 'object' || !('props' in node)) return [];
  const element = node as Element;
  return [...(element.type === 'button' ? [element] : []), ...buttons(element.props.children)];
}
const error = (message = 'Failed'): FeedItem => ({ type: 'error', id: 'e', kind: 'other', message });

describe('reports inside actions', () => {
  const item = { type: 'child_report', id: 'report', text: 'DELIVERED BODY', at: 1, report: { kind: 'child_report', child_session_id: 'child', title: 'Historical report', status: 'running' } } as const;
  const pending = [{ queue_id: 'pending', text: 'PENDING BODY', state: 'queued', origin: item.report }] as const;

  it('keeps delivered and pending bodies under a single closed Actions disclosure without stale activity', () => {
    const html = renderToStaticMarkup(FeedActions({ items: [item], pending: [...pending] }));
    expect(html).toContain('<details class="disc feed-actions">');
    expect(html).not.toContain('<details open');
    expect(html).not.toContain('reins');
    expect(html).not.toContain('status.running');
    expect(html).not.toContain('queue.sendNow');
    expect(html.indexOf('DELIVERED BODY')).toBeGreaterThan(html.indexOf('feed-actions-body'));
    expect(html.indexOf('PENDING BODY')).toBeGreaterThan(html.indexOf('feed-actions-body'));
    expect(html.lastIndexOf('</details>')).toBeGreaterThan(html.indexOf('PENDING BODY'));
    // Only the title of a delivered report shows outside, once per subsession.
    const outside = html.slice(html.lastIndexOf('</details>'));
    expect(outside.match(/class="thread-line"/g)).toHaveLength(1);
    expect(outside).not.toContain('BODY');
    expect(html).toContain('queue.state.queued');
    expect(html).toContain('feed.actions:2');
  });

  it('uses one Actions disclosure for the standalone FeedItemView fallback', () => {
    const render = FeedItemView as unknown as (props: { item: FeedItem }) => Element;
    const node = render({ item });
    expect(node.type).toBe(FeedActions);
    const html = renderToStaticMarkup(node);
    expect(html.match(/class="disc feed-actions"/g)).toHaveLength(1);
    expect(html).toContain('DELIVERED BODY');
  });

  it('counts and renders a delivered report once before QueueDropped, without historical activity', () => {
    harness.session.summary.state = 'done';
    const delivered = [{ ...pending[0], text: item.text, state: 'delivered' as const }];
    const html = renderToStaticMarkup(FeedActions({ items: [item], pending: delivered }));
    expect(html.split('DELIVERED BODY')).toHaveLength(2);
    expect(html).toContain('feed.actions:1');
    expect(html).not.toContain('reins');
    expect(html).not.toContain('status.running');
    expect(html).not.toContain('queue.state.delivered');
    expect(delivered[0].state).toBe('delivered');
  });

  it('animates only current streaming work, never an old report even during another turn', () => {
    harness.session.busy = true;
    expect(renderToStaticMarkup(FeedActions({ items: [item] }))).not.toContain('reins');
    const streaming = { type: 'assistant', id: 'stream', text: '', reasoning: 'Thinking', model: 'm', at: 1, first: false, streaming: true } as const;
    expect(renderToStaticMarkup(FeedActions({ items: [item, streaming] }))).toContain('reins');
    harness.session.busy = false;
    expect(renderToStaticMarkup(FeedActions({ items: [streaming] }))).not.toContain('reins');
  });
});

beforeEach(() => {
  harness.send.mockReset();
  harness.session.busy = false;
  harness.session.summary.state = 'error';
});

describe('recovery cards', () => {
  it('shows a warning without retry or any other action', () => {
    const node = card({ type: 'warning', id: 'reset', agentName: 'Mock agent' });
    expect(node.props.role).toBe('note');
    expect(node.props.className).toContain('warn');
    expect(buttons(node)).toEqual([]);
  });

  for (const message of ['Failed', 'sign in']) {
    it(`retries an idle error and guards a stale button (${message})`, () => {
      const retry = buttons(card(error(message))).find((b) => (b.props.children as unknown[]).includes('error.retry'))!;
      expect(retry.props.disabled).toBe(false);
      const click = retry.props.onClick as () => void;
      click();
      expect(harness.send).toHaveBeenCalledExactlyOnceWith('error.continueMessage');
      harness.send.mockClear();
      harness.session.busy = true;
      click();
      expect(harness.send).not.toHaveBeenCalled();
      expect(buttons(card(error(message))).find((b) => (b.props.children as unknown[]).includes('error.retry'))!.props.disabled).toBe(true);
      harness.session.busy = false;
      for (const state of ['running', 'waiting_for_user', 'waiting_for_limit', 'needs_balance']) {
        harness.session.summary.state = state;
        click();
        expect(harness.send).not.toHaveBeenCalled();
        expect(buttons(card(error(message))).find((b) => (b.props.children as unknown[]).includes('error.retry'))!.props.disabled).toBe(true);
      }
    });
  }
});
