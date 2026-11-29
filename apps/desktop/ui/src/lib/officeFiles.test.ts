import { beforeEach, expect, it, vi } from 'vitest';

const host = vi.hoisted(() => ({ files: vi.fn(), media: vi.fn(), invoke: vi.fn() }));
vi.mock('./spaceClient', () => ({ spaceClient: 'office', spaceFiles: host.files }));
vi.mock('../transport', () => ({ isDesktop: true }));
vi.mock('@tauri-apps/api/core', () => ({ invoke: host.invoke }));
vi.mock('./terminals', () => ({ DEMO_TERMINAL: false }));
vi.mock('../state/store', () => ({ useApp: { getState: vi.fn() } }));
vi.mock('./media', () => ({ mediaBlob: host.media }));
import { explorerAvailable, listDir, readFile, gitStatus } from './explorer';
import { documentBlob, documentText } from './documents';

beforeEach(() => vi.clearAllMocks());

it('lists the Office project and folders through the host even inside the desktop shell', async () => {
  host.files.mockResolvedValue({ scope: 1, files: [{ name: 'MOBILE-APP.md', is_dir: false }, { name: 'assets', is_dir: true }] });
  expect(explorerAvailable).toBe(true);
  expect(await listDir('/home/dev/project', 'docs')).toEqual([
    { name: 'assets', path: 'docs/assets', dir: true, hidden: false },
    { name: 'MOBILE-APP.md', path: 'docs/MOBILE-APP.md', dir: false, hidden: false },
  ]);
  expect(host.files).toHaveBeenCalledWith('/home/dev/project', 'docs');
  expect(await gitStatus('/home/dev/project')).toEqual({});
  expect(host.invoke).not.toHaveBeenCalled();
});

it('does not replace bridge failures or truncated listings with fake empty folders', async () => {
  host.files.mockRejectedValueOnce(new Error('Update the Office bridge'));
  await expect(listDir('/project', '')).rejects.toThrow('Update');
  host.files.mockResolvedValueOnce({ files: [], truncated: true });
  await expect(listDir('/project', '')).rejects.toThrow('too large');
});

it('reads the selected Office root without a desktop or phone media fallback', async () => {
  host.files.mockResolvedValue({ scope: 1, data: '# Мобильное приложение' });
  const blob = await documentBlob({ root: '/project', path: '/project/docs/MOBILE-APP.md', sessionId: 'office-session' });
  expect(await documentText(blob)).toBe('# Мобильное приложение');
  expect(host.files).toHaveBeenCalledWith('/project', 'docs/MOBILE-APP.md', true);
  expect((await readFile('/project', 'docs/MOBILE-APP.md')).text).toContain('приложение');
  expect(host.media).not.toHaveBeenCalled();
  expect(host.invoke).not.toHaveBeenCalled();
});

it('rejects desktop paths, missing files and aborted document reads visibly', async () => {
  await expect(documentBlob({ root: '/project', path: 'C:/private.txt', sessionId: null })).rejects.toThrow('inside');
  expect(host.files).not.toHaveBeenCalled();
  host.files.mockRejectedValueOnce(new Error('FileNotFoundError'));
  await expect(readFile('/project', 'missing.md')).rejects.toThrow('FileNotFoundError');
  const controller = new AbortController();
  controller.abort();
  await expect(documentBlob({ root: '/project', path: '/project/file.md', sessionId: null }, controller.signal)).rejects.toThrow();
});

it('resolves sibling links from documents while refusing traversal above the project', async () => {
  host.files.mockResolvedValue({ scope: 1, data: '# Readme' });
  await documentBlob({ root: '/project', path: '/project/docs/../README.md', sessionId: null });
  expect(host.files).toHaveBeenCalledWith('/project', 'README.md', true);
  host.files.mockClear();
  await expect(documentBlob({ root: '/project', path: '/project/../private.md', sessionId: null })).rejects.toThrow('inside');
  expect(host.files).not.toHaveBeenCalled();
});
