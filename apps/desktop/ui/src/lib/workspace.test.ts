import { beforeEach, describe, expect, it } from 'vitest';
import { flushWorkspace, loadWorkspace, resetWorkspaceCache, restoreEnabled, saveWorkspace, setDraft, setRestoreEnabled, trim } from './workspace';

const mem = new Map<string, string>();
globalThis.localStorage = { getItem: (k) => mem.get(k) ?? null, setItem: (k, v) => void mem.set(k, String(v)), removeItem: (k) => void mem.delete(k), clear: () => mem.clear(), key: () => null, length: 0 } as Storage;

describe('workspace restore', () => {
  beforeEach(() => {
    mem.clear();
    resetWorkspaceCache();
  });

  it('keeps the session, panel, drafts and scroll across a restart', () => {
    saveWorkspace((w) => {
      w.activeId = 's1';
      w.panelOpen = false;
      w.panelTab = 'preview';
      w.panelWidth = 520;
      w.scroll.s1 = 300;
      w.collapsedChildren.s1 = true;
      w.collapsedPlatformSessions['/projects/alpha'] = true;
    });
    setDraft('s1', 'half a thought');
    flushWorkspace();
    resetWorkspaceCache();
    expect(loadWorkspace()).toMatchObject({ activeId: 's1', panelOpen: false, panelTab: 'preview', panelWidth: 520, drafts: { s1: 'half a thought' }, collapsedChildren: { s1: true }, collapsedPlatformSessions: { '/projects/alpha': true }, scroll: { s1: 300 } });
  });

  it('forgets an emptied draft and keeps only the latest entries', () => {
    setDraft('a', 'x');
    setDraft('a', '');
    expect(loadWorkspace().drafts).toEqual({});
    const many = Object.fromEntries(Array.from({ length: 60 }, (_, i) => [`k${i}`, i]));
    expect(Object.keys(trim(many))).toHaveLength(50);
    expect(trim(many).k59).toBe(59);
  });

  it('restores attached draft files separately for each session', () => {
    saveWorkspace((w) => { w.attachments.s1 = [{ key: 'image', name: 'shot.png', path: '/attachments/shot.png' }]; });
    setDraft('s1', 'unfinished');
    setDraft('s2', 'another session');
    flushWorkspace();
    resetWorkspaceCache();
    expect(loadWorkspace().attachments.s1[0].path).toBe('/attachments/shot.png');
    expect(loadWorkspace().attachments.s2).toBeUndefined();
    expect(loadWorkspace().drafts.s1).toBe('unfinished');
  });

  it('restores nothing and stores nothing when turned off', () => {
    saveWorkspace((w) => (w.activeId = 's1'));
    flushWorkspace();
    setRestoreEnabled(false);
    expect(restoreEnabled()).toBe(false);
    resetWorkspaceCache();
    expect(loadWorkspace().activeId).toBeNull();
    setRestoreEnabled(true);
  });
});
