import type { ReactElement } from 'react';
import type { SessionState } from '../state/reducer';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';

const harness = vi.hoisted(() => ({
  slots: [] as unknown[], cursor: 0,
  layout: [] as (() => void)[], effects: [] as (() => void)[], cleanup: [] as (() => void)[],
  items: [] as unknown[], resize: () => {}, follow: (id: string) => { void id; },
  queued: [] as SessionState['queued'],
  workspace: { scroll: {} as Record<string, number> },
}));

vi.mock('react', () => {
  const effect = (queue: (() => void)[]) => (callback: () => void | (() => void), deps: unknown[]) => {
    const index = harness.cursor++;
    const previous = harness.slots[index] as unknown[] | undefined;
    harness.slots[index] = deps;
    if (!previous || deps.some((value, i) => value !== previous[i])) queue.push(() => {
      const cleanup = callback();
      if (cleanup) harness.cleanup.push(cleanup);
    });
  };
  return {
    useCallback: (callback: unknown, deps: unknown[]) => {
      const index = harness.cursor++;
      const previous = harness.slots[index] as { deps: unknown[]; callback: unknown } | undefined;
      if (!previous || deps.some((value, i) => value !== previous.deps[i])) harness.slots[index] = { deps, callback };
      return (harness.slots[index] as { callback: unknown }).callback;
    },
    useRef: (value: unknown) => {
      const index = harness.cursor++;
      return harness.slots[index] ??= { current: value };
    },
    useState: (value: unknown) => {
      const index = harness.cursor++;
      if (!(index in harness.slots)) harness.slots[index] = value;
      return [harness.slots[index], (next: unknown) => { harness.slots[index] = next; }];
    },
    useLayoutEffect: effect(harness.layout), useEffect: effect(harness.effects),
  };
});
vi.mock('../state/store', () => ({ useActive: (selector: (state: unknown) => unknown) => selector({ items: harness.items, queued: harness.queued }), useApp: (selector: (state: unknown) => unknown) => selector({ activeId: 'session', historyPaging: {} }) }));
vi.mock('../lib/workspace', () => ({ loadWorkspace: () => harness.workspace, saveWorkspace: vi.fn((edit: (workspace: typeof harness.workspace) => void) => edit(harness.workspace)) }));
vi.mock('../lib/feedScroll', () => ({ onFollowFeed: (listener: (id: string) => void) => { harness.follow = listener; } }));
vi.mock('../i18n', () => ({ t: (key: string) => key }));
vi.mock('./History', () => ({ useJump: () => {} }));
vi.mock('./MemoryCard', () => ({ MemoryFeedLine: () => null }));
vi.mock('./blocks', () => ({ FeedActions: () => null, FeedItemView: () => null }));
vi.mock('./ui', () => ({ Icon: () => null }));

import { Feed } from './Feed';
import { FeedActions } from './blocks';

type Element = ReactElement<Record<string, unknown>>;
type TouchHandler = (event: { touches: { clientY: number }[] }) => void;

function mount() {
  const node = { scrollHeight: 1000, clientHeight: 400, scrollTop: 600 };
  let writes = 0;
  let top = node.scrollTop;
  Object.defineProperty(node, 'scrollTop', { get: () => top, set: (value: number) => { writes++; top = value; } });
  let tree: Element;
  const render = () => {
    harness.cursor = 0;
    tree = Feed() as Element;
    const feed = (tree.props.children as Element[])[0];
    (feed.props.ref as { current: unknown }).current = node;
    const content = (feed.props.children as Element[]).find(node => node?.props?.className === 'feed-in' || node?.props?.className === 'feed-empty')!;
    if (content.props.ref) (content.props.ref as { current: unknown }).current = {};
    harness.layout.splice(0).forEach(effect => effect());
    harness.effects.splice(0).forEach(effect => effect());
  };
  const props = () => ((tree.props.children as Element[])[0]).props;
  let geometry = { scrollHeight: node.scrollHeight, clientHeight: node.clientHeight };
  render();
  writes = 0;
  return {
    node, render, writes: () => writes,
    content: () => (props().children as Element[]).find(node => node?.props?.className === 'feed-in' || node?.props?.className === 'feed-empty')!,
    hasJump: () => { render(); return !!(tree.props.children as Element[])[1]; },
    hide: () => { geometry = { scrollHeight: node.scrollHeight, clientHeight: node.clientHeight }; node.scrollHeight = 0; node.clientHeight = 0; top = 0; harness.resize(); },
    // Show восстанавливает только geometry. Позицию обязан сохранять production Feed.
    show: () => { node.scrollHeight = geometry.scrollHeight; node.clientHeight = geometry.clientHeight; render(); harness.resize(); },
    scroll: (value: number) => { top = value; (props().onScroll as () => void)(); },
    touch: (name: string, y?: number) => (props()[name] as TouchHandler)({ touches: y === undefined ? [] : [{ clientY: y }] }),
    wheelUp: () => (props().onWheel as (event: { deltaY: number }) => void)({ deltaY: -1 }),
    jump: () => { render(); const button = (tree.props.children as Element[])[1]; (button.props.onClick as () => void)(); },
    grow: (resize = true) => { node.scrollHeight += 100; harness.items = [...harness.items]; render(); if (resize) harness.resize(); },
  };
}

beforeEach(() => {
  vi.useFakeTimers();
  harness.slots = []; harness.cursor = 0; harness.items = [{}];
  harness.queued = [];
  harness.workspace = { scroll: {} };
  vi.stubGlobal('ResizeObserver', class {
    constructor(callback: () => void) { harness.resize = callback; }
    observe() {} disconnect() {}
  });
});

describe('pending reports in Feed', () => {
  const report = { queue_id: 'report', text: 'Full task data', state: 'queued', origin: { kind: 'child_report', child_session_id: 'child', title: 'Tests', status: 'running' } } as const;
  const user = { queue_id: 'user', text: 'User input', state: 'queued' } as const;
  const actions = (content: Element) => ((content.props.children as unknown[])[0] as Element[]).map(row => row.props.children as Element).filter(child => child.type === FeedActions);

  it('shows trusted reports even before the first message and observes the new content', () => {
    harness.items = [];
    const feed = mount();
    expect(feed.content().props.className).toBe('feed-empty');
    const observe = vi.fn();
    vi.stubGlobal('ResizeObserver', class { observe = observe; disconnect() {} });
    harness.queued = [report, user];
    feed.render();
    expect(feed.content().props.className).toBe('feed-in');
    expect(actions(feed.content())).toHaveLength(1);
    expect(actions(feed.content())[0].props.pending).toEqual([report]);
    expect(observe).toHaveBeenCalledTimes(2);
    expect(harness.queued).toEqual([report, user]);
  });

  it('keeps ordinary queued input out of Feed and preserves the empty-state presentation', () => {
    harness.items = [];
    harness.queued = [user];
    expect(mount().content().props.className).toBe('feed-empty');
  });

  it('shows an existing legacy report in Actions even when the history is empty', () => {
    harness.items = [];
    const legacy = { queue_id: 'legacy', text: 'Legacy data', state: 'queued', report: report.origin } as const;
    harness.queued = [legacy, { ...user, origin: { kind: 'user' }, report: report.origin }];
    const feed = mount();
    expect(feed.content().props.className).toBe('feed-in');
    expect(actions(feed.content())[0].props.pending).toEqual([legacy]);
  });

  it('selects only reports alongside messages and removes the group when the queue consumes them', () => {
    harness.queued = [user, report];
    const feed = mount();
    expect(actions(feed.content())[0].props.pending).toEqual([report]);
    harness.queued = [user];
    feed.render();
    expect(actions(feed.content())).toEqual([]);
  });
});
afterEach(() => {
  harness.cleanup.splice(0).forEach(cleanup => cleanup());
  vi.useRealTimers(); vi.unstubAllGlobals();
});

describe('Feed following during manual scrolling', () => {
  it('keeps an upward wheel paused when a queued scroll still reports the old bottom', () => {
    const feed = mount();
    feed.wheelUp();
    feed.scroll(600);
    feed.grow();
    expect(feed.node.scrollTop).toBe(600);
  });

  it('does not follow image growth after a shrinking image clamps history to the bottom', () => {
    const feed = mount();
    feed.wheelUp();
    feed.node.scrollHeight = 900;
    feed.scroll(500);
    feed.grow();
    expect(feed.node.scrollTop).toBe(500);
  });

  it('preserves manual position and saved offset through zero-geometry scroll and show', () => {
    const feed = mount();
    feed.scroll(200);
    expect(harness.workspace.scroll.session).toBe(400);
    feed.hide(); feed.scroll(0);
    feed.show();
    expect({ top: feed.node.scrollTop, saved: harness.workspace.scroll.session, away: feed.hasJump() }).toEqual({ top: 200, saved: 400, away: true });
    feed.grow();
    expect(feed.node.scrollTop).toBe(200);
    feed.jump();
    expect(feed.node.scrollTop).toBe(700);
  });

  it('does not resume following when touch settles150ms inside a hidden frame', () => {
    const feed = mount();
    feed.scroll(200);
    feed.touch('onTouchStart', 100); feed.touch('onTouchMove', 60); feed.touch('onTouchEnd');
    feed.hide();
    vi.advanceTimersByTime(150);
    feed.show();
    expect({ top: feed.node.scrollTop, saved: harness.workspace.scroll.session, away: feed.hasJump() }).toEqual({ top: 200, saved: 400, away: true });
    feed.grow();
    expect(feed.node.scrollTop).toBe(200);
  });

  it('keeps genuine bottom following after a stationary tap settles while hidden', () => {
    const feed = mount();
    feed.touch('onTouchStart', 100); feed.touch('onTouchEnd');
    feed.hide(); vi.advanceTimersByTime(150); feed.show(); feed.grow();
    expect(feed.node.scrollTop).toBe(700);
    expect(feed.hasJump()).toBe(false);
  });

  it('defers restoring hidden manual history until the active finger is released', () => {
    const feed = mount(); feed.scroll(200);
    feed.touch('onTouchStart', 100); feed.hide(); feed.show();
    expect(feed.writes()).toBe(0);
    feed.touch('onTouchEnd'); vi.advanceTimersByTime(150);
    expect(feed.node.scrollTop).toBe(200);
    expect(harness.workspace.scroll.session).toBe(400);
    feed.grow(); expect(feed.node.scrollTop).toBe(200);
  });

  it('does not snap after touchend while momentum is still at the bottom', () => {
    const feed = mount();
    feed.touch('onTouchStart', 100);
    feed.touch('onTouchMove', 80);
    feed.touch('onTouchEnd');
    feed.grow();
    expect(feed.writes()).toBe(0);
    feed.scroll(580);
    vi.advanceTimersByTime(200);
    feed.grow();
    expect(feed.node.scrollTop).toBe(580);
  });

  it('preserves reading history on send, and the arrow explicitly resumes following', () => {
    const feed = mount();
    feed.scroll(590);
    harness.follow('session');
    feed.grow();
    expect(feed.node.scrollTop).toBe(590);
    feed.jump();
    expect(feed.node.scrollTop).toBe(700);
    feed.grow();
    expect(feed.node.scrollTop).toBe(800);
  });

  it('never scrolls while a finger is down, including on send', () => {
    const feed = mount();
    feed.touch('onTouchStart', 100);
    harness.follow('session');
    feed.grow();
    expect(feed.writes()).toBe(0);
  });

  it('keeps desktop following at the bottom through content growth and send', () => {
    const feed = mount();
    feed.grow();
    expect(feed.node.scrollTop).toBe(700);
    harness.follow('session');
    feed.grow();
    expect(feed.node.scrollTop).toBe(800);
    expect(feed.writes()).toBe(2);
  });

  it('uses only the observer for growth and ignores a queued event at the previous bottom', () => {
    const feed = mount();
    feed.grow(false);
    expect(feed.writes()).toBe(0);
    feed.scroll(600);
    harness.resize();
    expect(feed.node.scrollTop).toBe(700);
    expect(feed.writes()).toBe(1);
  });

  it('extends the touch pause through momentum and resumes only once it settles at bottom', () => {
    const feed = mount();
    feed.touch('onTouchStart', 100);
    feed.touch('onTouchMove', 80);
    feed.touch('onTouchEnd');
    vi.advanceTimersByTime(100);
    feed.scroll(595);
    vi.advanceTimersByTime(100);
    feed.scroll(600);
    feed.grow();
    expect(feed.writes()).toBe(0);
    feed.scroll(700);
    vi.advanceTimersByTime(151);
    feed.grow();
    expect(feed.node.scrollTop).toBe(800);
  });

  it('resumes following after a stationary tap without interrupting the touch', () => {
    const feed = mount();
    feed.touch('onTouchStart', 100);
    feed.grow();
    feed.touch('onTouchEnd');
    expect(feed.writes()).toBe(0);
    vi.advanceTimersByTime(151);
    expect(feed.node.scrollTop).toBe(700);
  });

  it('pauses on an upward desktop wheel before its scroll event, and resumes at the bottom', () => {
    const feed = mount();
    feed.wheelUp();
    feed.grow();
    expect(feed.node.scrollTop).toBe(600);
    feed.scroll(700);
    feed.grow();
    expect(feed.node.scrollTop).toBe(800);
  });

  it('cancels the momentum timer when the feed unmounts', () => {
    const feed = mount();
    feed.touch('onTouchStart', 100);
    feed.grow();
    feed.touch('onTouchEnd');
    harness.cleanup.splice(0).forEach(cleanup => cleanup());
    vi.advanceTimersByTime(200);
    expect(feed.writes()).toBe(0);
  });
});
