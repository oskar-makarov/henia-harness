import { describe, expect, it } from 'vitest';
import type { ReviewDraft } from '@protocol/ReviewDraft';

describe('review draft wire serialization', () => {
  it('keeps screenshot, point, selector, comment and resolved state', () => {
    const draft: ReviewDraft = {
      comments: [{ id: 'note-1', frame_path: 'C:/data/app/shot.png', url: 'http://localhost:5173/settings',
        title: 'Settings', width: 800, height: 600, selector: 'button "Save"',
        rect: { x: 10, y: 20, width: 90, height: 32 }, x: 40, y: 28,
        comment: 'Move this button closer to the title.', resolved: true, submitted: true }],
    };
    const sent = JSON.parse(JSON.stringify(draft)) as ReviewDraft;
    expect(sent).toEqual(draft);
  });
});
