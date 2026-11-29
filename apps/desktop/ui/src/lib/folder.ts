import { t } from '../i18n';
import { isDesktop } from '../transport';

/** The folder name of a project path. */
export const projectName = (path: string) => path.replace(/[\\/]+$/, '').split(/[\\/]/).pop() || path;

/** Asks for a project folder: the system dialog in the app, a text prompt in a browser. */
export async function pickFolder(title: string): Promise<string | null> {
  if (isDesktop) {
    const { open } = await import('@tauri-apps/plugin-dialog');
    const picked = await open({ directory: true, multiple: false, title });
    return typeof picked === 'string' ? picked : null;
  }
  return window.prompt(t('folder.promptPath', { title }))?.trim() || null;
}
