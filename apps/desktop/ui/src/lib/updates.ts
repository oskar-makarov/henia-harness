// Updates as the desktop shell runs them (src-tauri/src/updates.rs): checked by themselves,
// downloaded in the background, applied only after the user agrees.
import { create } from 'zustand';
import { isDesktop } from '../transport';
import { showcase } from './showcase';
import { SERVER_URL } from './server';

export type UpdateStatus =
  | { state: 'idle' }
  | { state: 'checking' }
  | { state: 'up_to_date' }
  | { state: 'downloading'; version: string; received: number; total: number | null }
  | { state: 'ready'; version: string; notes: string; pub_date: string | null }
  | { state: 'error'; kind: 'network' | 'signature' | 'not_writable' | 'install'; message: string; manual_url: string | null };

export type Channel = 'stable' | 'beta';

export interface UpdateView {
  status: UpdateStatus;
  current: string;
  channel: Channel;
  auto: boolean;
  /** Unix time in milliseconds. */
  last_check: number | null;
  portable: boolean;
  /** The verified update that waits, whatever the last check said, until it is installed. */
  ready: { version: string; notes: string; pub_date: string | null } | null;
}

const invoke = async <T>(command: string, args?: Record<string, unknown>) => (await import('@tauri-apps/api/core')).invoke<T>(command, args);

/** Screenshots show an update state on mock data: `?update=ready` and so on. */
function showcaseView(): UpdateView | null {
  const want = new URLSearchParams(globalThis.location?.search ?? '').get('update');
  if (!showcase || !want) return null;
  const statuses: Record<string, UpdateStatus> = {
    checking: { state: 'checking' },
    up_to_date: { state: 'up_to_date' },
    downloading: { state: 'downloading', version: '0.2.0', received: 9_400_000, total: 21_800_000 },
    ready: { state: 'ready', version: '0.2.0', notes: '- Sessions continue after a limit resets.\n- Schedules in the context panel.\n- Faster model lists.', pub_date: '2026-03-10T00:00:00Z' },
    error: { state: 'error', kind: 'network', message: 'The update server could not be reached.', manual_url: null },
    not_writable: { state: 'error', kind: 'not_writable', message: 'Henia cannot write to C:\\Program Files\\Henia, so it cannot replace its exe. Download 0.2.0 by hand and put it there.', manual_url: `${SERVER_URL}/v1/files/0.2.0/henia_0.2.0_x64.exe` },
  };
  const status = statuses[want] ?? { state: 'idle' };
  const ready = status.state === 'ready' ? { version: status.version, notes: status.notes, pub_date: status.pub_date } : null;
  return { status, current: '0.1.0', channel: 'stable', auto: true, last_check: Date.now() - 12 * 60_000, portable: true, ready };
}

interface UpdateStore {
  /** `null` outside the desktop app, where nothing updates. */
  view: UpdateView | null;
  /** The Restart and update dialog is open. Later only closes it: the sidebar item stays. */
  asking: boolean;
  check(): void;
  setSettings(channel: Channel, auto: boolean): void;
  install(): Promise<void>;
  ask(open: boolean): void;
}

export const useUpdates = create<UpdateStore>((set) => {
  if (isDesktop) {
    void (async () => {
      let revision = 0;
      try {
        const { listen } = await import('@tauri-apps/api/event');
        await listen<UpdateView>('update', (e) => { revision++; set({ view: e.payload }); });
      } catch { /* The initial snapshot is still useful if subscribing fails. */ }
      // Subscribe first, then read. A newer event must not be overwritten by a late snapshot.
      const before = revision;
      const view = await invoke<UpdateView>('get_update');
      if (revision === before) set({ view });
    })().catch(() => undefined);
  }
  return {
    view: isDesktop ? null : showcaseView(),
    asking: false,
    check: () => void invoke<UpdateView>('check_update').then((view) => set({ view }), () => undefined),
    setSettings: (channel, auto) => void invoke<UpdateView>('set_update_settings', { channel, auto }).then((view) => set({ view })),
    install: () => invoke<void>('install_update'),
    ask: (open) => set({ asking: open }),
  };
});
