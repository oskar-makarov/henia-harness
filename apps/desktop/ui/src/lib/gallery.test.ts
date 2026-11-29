import { describe, expect, it } from 'vitest';
import type { Event, SessionInfo, ToolResult } from '../protocol/types';
import { MAIN_SESSION } from '../transport/scenarios';
import { emptySession, reduce } from '../state/reducer';
import { attachmentShots, galleryIndex, sessionGallery } from './gallery';

const info: SessionInfo = {
  id: 'gallery', title: 'Gallery', project_path: '/project', state: 'done', permission_mode: 'ask', provider_id: 'venice', model: 'm',
  model_info: null, context_tokens: 0, last_error: null, created_at: 1, updated_at: 1, ...MAIN_SESSION,
};
const image: ToolResult = { kind: 'images', images: [{ path: '/generated.png', width: 1024, height: 768, provider_id: 'provider', format: 'png', model: 'm', cost_usd: null, elapsed_ms: 0, blurred: false }], request: null };

function history(results: ToolResult[], failed = false) {
  const events: Event[] = [{ type: 'InputDelivered', queue_id: null, message: {
    id: 'user', role: 'user', text: 'Look\n\nAttached files:\n- /photo.PNG\n- /notes.txt', reasoning: '',
    tool_calls: [], tool_call_id: null, tool_result: null, is_error: false, trimmed: false,
  } }];
  for (const [i, result] of results.entries()) {
    events.push({ type: 'ToolCallStarted', message_id: 'assistant', call_id: String(i), name: result.kind, arguments: '{}', title: null, kind: null });
    events.push({ type: 'ToolCallFinished', call_id: String(i), result, is_error: failed });
  }
  return events.reduce((state, event, i) => reduce(state, event, i), emptySession(info)).items;
}

describe('session image gallery', () => {
  it('replays attachments, generated images, queued and draft images in order', () => {
    const shots = sessionGallery(history([image]), [{ text: 'Attached files:\n- /queued.jpg' }], attachmentShots([{ path: '/draft.webp', name: 'draft.webp' }]));
    expect(shots.map((s) => s.path)).toEqual(['/photo.PNG', '/generated.png', '/queued.jpg', '/draft.webp']);
    expect(shots[1]).toMatchObject({ width: 1024, height: 768 });
    expect(galleryIndex(shots, '/generated.png')).toBe(1);
  });

  it('keeps the selected path when earlier messages or new images appear', () => {
    const first = sessionGallery([], [], [{ path: '/selected.png', caption: 'Selected', width: 1, height: 1 }]);
    const selected = first[0].path;
    const updated = sessionGallery(history([image]), [], [...first, { path: '/new.png', caption: 'New', width: 1, height: 1 }]);
    expect(updated[galleryIndex(updated, selected)].path).toBe(selected);
  });

  it('deduplicates slash variants and preserves shot dimensions and overlays', () => {
    const shots = sessionGallery([], [], [
      { path: 'C:\\pictures\\one.png', caption: 'Screen', width: 800, height: 600, click: { x: 10, y: 20 } },
      { path: 'C:/pictures/one.png', caption: 'one.png', width: 0, height: 0 },
    ]);
    expect(shots).toHaveLength(1);
    expect(shots[0]).toMatchObject({ width: 800, height: 600, click: { x: 10, y: 20 } });
  });

  it('includes available tool screenshots and excludes failed results', () => {
    const browser: ToolResult = { kind: 'browser', frame_path: '/browser.png', width: 800, height: 600, click: null, title: 'Page', url: 'http://localhost', text: null };
    const camera: ToolResult = { kind: 'capture', camera: 'Camera', shots: [{ path: '/camera.png', width: 640, height: 480, at: 1 }] };
    const simulator: ToolResult = { kind: 'simulator', simulator: 'wokwi', state: 'exited', title: 'Board', output: '', screenshot: '/board.png' };
    expect(sessionGallery(history([browser, camera, simulator]), [], []).map((s) => s.path)).toEqual(['/photo.PNG', '/browser.png', '/camera.png', '/board.png']);
    expect(sessionGallery(history([image], true), [], []).map((s) => s.path)).toEqual(['/photo.PNG']);
  });

  it('excludes pending uploads and non-images, retaining the name of a saved image', () => {
    expect(attachmentShots([{ path: null, name: 'pending.png' }, { path: '/a.txt', name: 'a.txt' }, { path: '/saved', name: 'photo.jpg' }]))
      .toEqual([{ path: '/saved', caption: 'photo.jpg', width: 0, height: 0 }]);
    expect(galleryIndex([], '/missing.png')).toBe(0);
  });

  it('includes visual comparisons and layout shots, but not missing screenshots', () => {
    const visual: ToolResult = { kind: 'visual', mode: 'compare', run_id: 'run', project: '/project', in_repo: true, screens: [{
      key: 'home', target: { name: 'Home', url: '/', width: 800, height: 600, theme: 'light' },
      state: 'changed', baseline_path: '/before.png', current_path: '/after.png', diff_path: '/diff.png', changed_percent: 1, regions: [],
    }] };
    const check: ToolResult = { kind: 'ui_check', url: '/', findings: [], shots: [{ frame_path: '/layout.png', width: 390, height: 844, theme: 'dark' }, { frame_path: null, width: 800, height: 600, theme: 'light' }] };
    const shots = sessionGallery(history([visual, check]), [], []);
    expect(shots.map((s) => s.path)).toEqual(['/photo.PNG', '/before.png', '/after.png', '/diff.png', '/layout.png']);
    expect(shots[4]).toMatchObject({ width: 390, height: 844 });
  });
});
