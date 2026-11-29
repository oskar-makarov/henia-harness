// Interface scale: the zoom of the desktop window's web view, so every element and font
// grows together and stays crisp. Kept in this computer's storage; the phone keeps its own.
import { create } from 'zustand';
import { isDesktop } from '../transport';
import { fmtPercent } from '../i18n';

export const SCALES = [0.8, 0.9, 1, 1.1, 1.25, 1.5] as const;
const KEY = 'henia.uiScale';

const valid = (v: unknown): v is number => typeof v === 'number' && (SCALES as readonly number[]).includes(v);

export function readScale(): number {
  try {
    const v: unknown = JSON.parse(localStorage.getItem(KEY) ?? '1');
    return valid(v) ? v : 1;
  } catch {
    return 1;
  }
}

/** The zoom of this window's web view; nothing outside the desktop app. */
export async function zoomWindow(scale: number) {
  if (!isDesktop) return;
  const { getCurrentWebview } = await import('@tauri-apps/api/webview');
  await getCurrentWebview().setZoom(scale);
}

export const useScale = create<{ scale: number; /** A shortcut changed it a moment ago: the toast shows. */ flash: boolean }>(() => ({ scale: readScale(), flash: false }));
let flashTimer: ReturnType<typeof setTimeout> | undefined;

export function setScale(scale: number, flash = false) {
  if (!valid(scale)) return;
  try {
    localStorage.setItem(KEY, JSON.stringify(scale));
  } catch {
    // Storage may be unavailable, the scale then lives for this run only.
  }
  useScale.setState({ scale, ...(flash ? { flash: true } : {}) });
  if (flash) {
    clearTimeout(flashTimer);
    flashTimer = setTimeout(() => useScale.setState({ flash: false }), 1200);
  }
  void zoomWindow(scale).catch(() => undefined);
}

/** One preset up or down from the current scale. */
export function stepScale(dir: 1 | -1) {
  const i = SCALES.indexOf(useScale.getState().scale as (typeof SCALES)[number]);
  const next = SCALES[Math.min(SCALES.length - 1, Math.max(0, (i < 0 ? SCALES.indexOf(1) : i) + dir))];
  setScale(next, true);
}

/**
 * Ctrl or Cmd with = or + (bigger), - (smaller) and 0 (100 %). Matched on the character and
 * the physical key, so it works on layouts where + is its own key and = needs Shift.
 */
export function scaleKey(e: KeyboardEvent): 1 | -1 | 0 | null {
  if (!(e.ctrlKey || e.metaKey) || e.altKey) return null;
  if (e.key === '+' || e.key === '=' || e.code === 'Equal' || e.code === 'NumpadAdd') return 1;
  if (e.key === '-' || e.code === 'Minus' || e.code === 'NumpadSubtract') return -1;
  if (!e.shiftKey && (e.code === 'Digit0' || e.code === 'Numpad0')) return 0;
  return null;
}

export const percent = (scale: number) => fmtPercent(Math.round(scale * 100));
