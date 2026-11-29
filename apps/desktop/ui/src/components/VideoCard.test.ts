import { createElement } from 'react';
import { renderToStaticMarkup } from 'react-dom/server';
import { beforeEach, expect, it, vi } from 'vitest';
const state = vi.hoisted(() => ({ load: false, cursor: 0, url: '', error: '' }));
vi.mock('react', async (original) => ({ ...await original<typeof import('react')>(), useState: () => [state.cursor++ === 0 ? state.load : false, vi.fn()] }));
vi.mock('../lib/media', () => ({ useVideo: (_path: string, _session: string, load: boolean) => load ? { url: state.url, error: state.error } : {} }));
vi.mock('../lib/files', () => ({ useImage: () => null }));
vi.mock('../state/store', () => ({ useActive: () => [] }));
vi.mock('../i18n', () => ({ t: (key: string) => key }));
vi.mock('./ui', () => ({ CopyButton: () => null, Icon: () => null, IconButton: () => null }));
import { VideoCard } from './Widgets';

beforeEach(() => { state.load = false; state.cursor = 0; state.url = ''; state.error = ''; });
const render = () => renderToStaticMarkup(createElement(VideoCard, { video: { path: '/clip.mp4', mime: 'video/mp4' }, sessionId: 's' }));
it('waits for a user action before mounting a player', () => {
  expect(render()).toContain('media.load');
  state.cursor = 0;
  expect(render()).not.toContain('<video');
});
it('renders native controls without autoplay and surfaces loader errors', () => {
  state.load = true; state.url = 'blob:clip';
  const html = render();
  expect(html).toContain('<video controls="" playsInline="" preload="metadata" src="blob:clip"');
  expect(html).not.toContain('autoplay');
  state.cursor = 0; state.url = ''; state.error = 'Session denied';
  const error = render();
  expect(error).toContain('role="alert">media.readFailed');
  expect(error).toContain('Session denied');
});
