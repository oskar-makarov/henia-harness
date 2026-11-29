// Product tests for the start of the app: the splash screen follows real stages, shows only
// when the start takes long enough to notice, and the window is never left hidden.
import { beforeEach, describe, expect, it, vi } from 'vitest';
import { begin, failStart, finish, reach, SPLASH_AFTER, useStartup } from './lib/startup';

describe('the start of the app', () => {
  beforeEach(() => {
    vi.useRealTimers();
    useStartup.setState({ stage: 'core', error: null, splash: false, done: false });
  });

  it('goes straight to the window without a splash screen when the start is quick', () => {
    vi.useFakeTimers();
    const show = vi.fn();
    begin(show);
    reach('database');
    reach('load');
    finish();
    vi.advanceTimersByTime(SPLASH_AFTER * 2);
    expect(useStartup.getState()).toMatchObject({ splash: false, done: true, stage: 'ready' });
    expect(show).toHaveBeenCalledTimes(1);
  });

  it('puts up the splash screen once the start takes longer, and shows the window with it', () => {
    vi.useFakeTimers();
    const show = vi.fn();
    begin(show);
    reach('sessions');
    vi.advanceTimersByTime(SPLASH_AFTER - 1);
    expect(useStartup.getState().splash).toBe(false);
    expect(show).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1);
    expect(useStartup.getState().splash).toBe(true);
    expect(show).toHaveBeenCalledTimes(1);
    finish();
    expect(useStartup.getState()).toMatchObject({ done: true, stage: 'ready' });
  });

  it('only moves forward through real startup stages', () => {
    reach('server');
    reach('database');
    expect(useStartup.getState().stage).toBe('server');
  });

  it('keeps the splash screen up with the reason when the core cannot open', () => {
    const show = vi.fn();
    begin(show);
    failStart('database is locked');
    expect(useStartup.getState()).toMatchObject({ splash: true, error: 'database is locked' });
    expect(show).toHaveBeenCalled();
  });
});
