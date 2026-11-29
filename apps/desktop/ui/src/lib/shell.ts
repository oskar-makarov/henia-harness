// The desktop shell around the UI: tray, closing into the tray, notifications.
// `null` in a browser, where there is no shell.
import { isDesktop } from '../transport';

export interface ShellSettings {
  close_to_tray: boolean;
  notify: boolean;
}

/** One line of the tray menu; an empty id is a separator. */
export interface TrayItem {
  id: string;
  label: string;
  enabled: boolean;
}

export interface TrayState {
  status: 'idle' | 'busy' | 'attention';
  tooltip: string;
  items: TrayItem[];
  hint_title: string;
  hint_body: string;
}

const invoke = async <T>(command: string, args?: Record<string, unknown>) => (await import('@tauri-apps/api/core')).invoke<T>(command, args);

export const shell = isDesktop
  ? {
      settings: () => invoke<ShellSettings>('get_shell_settings'),
      setSettings: (s: ShellSettings) => invoke<void>('set_shell_settings', { closeToTray: s.close_to_tray, notify: s.notify }),
      tray: (state: TrayState) => invoke<void>('update_tray', { state }),
      /** Shown only while the window is hidden and notifications are on: the shell decides. */
      notify: (title: string, body: string) => invoke<void>('notify', { title, body }),
      show: () => invoke<void>('show_window'),
      /** The window's color behind the page, so its one-pixel frame matches the theme. */
      windowColor: (red: number, green: number, blue: number) => invoke<void>('set_window_color', { red, green, blue }),
      quit: () => invoke<void>('quit_app'),
      openUrl: (url: string) => invoke<void>('open_url', { url }),
      /** A terminal with the agent's own CLI, where the user signs in. */
      openSignIn: (agent: string) => invoke<void>('open_terminal', { agent }),
      /** A small project in the temp folder to try Henia on; returns its path. */
      sampleProject: () => invoke<string>('create_sample_project'),
      /** Clicks in the tray menu: `new`, `quit`, `updates` or `session:<id>`. */
      onTray: async (listener: (id: string) => void) => (await import('@tauri-apps/api/event')).listen<string>('tray', (e) => listener(e.payload)),
    }
  : null;
