// The data folder: where it is, moving it, opening one moved by hand. The desktop shell
// does the work (see datafolder.rs); a browser shows a demo folder and cannot change it.
import { useEffect } from 'react';
import { fmtNumber, t, type Key } from '../i18n';
import { useApp } from '../state/store';
import { isDesktop } from '../transport';

export type DataSource = 'env' | 'exe' | 'chosen' | 'system';

export interface FolderInfo {
  path: string;
  source: DataSource;
  portable: boolean;
  /** No database was there when Henia started: a first start, or data moved away by hand. */
  fresh: boolean;
  system_path: string | null;
  /** A move asked for earlier failed at this start: why. Given once. */
  move_error: string | null;
}

/** What a move or an opening would do, or the code of why it cannot. */
export interface FolderCheck {
  problem: Problem | null;
  detail: string | null;
  files: number;
  bytes: number;
  free: number | null;
}

export type Problem = 'same' | 'nested' | 'not_empty' | 'no_space' | 'not_absolute' | 'not_henia' | 'missing' | 'busy' | 'portable' | 'unreadable' | 'no_settings';

export const PROBLEMS: Problem[] = ['same', 'nested', 'not_empty', 'no_space', 'not_absolute', 'not_henia', 'missing', 'busy', 'portable', 'unreadable', 'no_settings'];

const invoke = async <T>(command: string, args?: Record<string, unknown>) => (await import('@tauri-apps/api/core')).invoke<T>(command, args);

const DEMO: FolderInfo = { path: 'C:\\Users\\you\\AppData\\Roaming\\Henia', source: 'system', portable: false, fresh: false, system_path: 'C:\\Users\\you\\AppData\\Roaming\\Henia', move_error: null };

export const dataFolder = {
  info: (): Promise<FolderInfo> => (isDesktop ? invoke<FolderInfo>('data_folder') : Promise.resolve(DEMO)),
  checkMove: (to: string): Promise<FolderCheck> =>
    isDesktop ? invoke<FolderCheck>('data_check_move', { to }) : Promise.resolve({ problem: null, detail: null, files: 48210, bytes: 112_742_891_520, free: 402_653_184_000 }),
  checkAttach: (folder: string): Promise<FolderCheck> =>
    isDesktop ? invoke<FolderCheck>('data_check_attach', { folder }) : Promise.resolve({ problem: null, detail: null, files: 0, bytes: 0, free: null }),
  /** Henia restarts and copies at the start; the window goes away. */
  move: (to: string) => (isDesktop ? invoke<void>('data_move', { to }) : Promise.resolve()),
  /** Henia restarts on the folder; nothing is copied. */
  attach: (folder: string) => (isDesktop ? invoke<void>('data_attach', { folder }) : Promise.resolve()),
};


/** The words for a problem code of the shell. */
export const problemText = (code: string): string => t(`data.problem.${code}` as Key);

/** At start: a move asked for earlier that failed says so once. The data stayed where it was. */
export function MoveNotice() {
  useEffect(() => {
    dataFolder.info().then((i) => {
      if (i.move_error) useApp.getState().fail(t('data.moveFailed', { error: i.move_error }));
    }, () => undefined);
  }, []);
  return null;
}

/** Sizes as people read them: MB below a gigabyte, GB above (as the process list says it). */
export function fmtSize(bytes: number): string {
  const mb = bytes / 1_048_576;
  return mb >= 1024 ? t('proc.gb', { n: fmtNumber(Math.round((mb / 1024) * 10) / 10) }) : t('proc.mb', { n: fmtNumber(Math.round(mb)) });
}
