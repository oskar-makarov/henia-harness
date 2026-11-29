// Where a native app the agent looked at runs: the platform, the device and the window, as
// one short line for the feed cards ("Pixel 8 emulator · Android 15", "Windows 11 · Notes").
import type { AppTarget } from '@protocol/AppTarget';
import { t } from '../i18n';

/** Platform names are names: the same in every language. */
const PLATFORM: Record<AppTarget['platform'], string> = {
  web: 'Web',
  android: 'Android',
  ios: 'iOS',
  macos: 'macOS',
  windows: 'Windows',
  linux: 'Linux',
};

/** A phone or a simulator, as against a desktop window. */
export const isMobile = (target: AppTarget) => target.platform === 'android' || target.platform === 'ios';

/** The icon of the platform: a phone or a screen. */
export const targetIcon = (target: AppTarget) => (isMobile(target) ? 'phone' : 'monitor');

/** The device (an emulator or a simulator said so), the system, and a desktop app's window. */
export function targetLabel(target: AppTarget): string {
  const parts: string[] = [];
  if (target.device) {
    parts.push(
      target.virtual_device
        ? t(target.platform === 'ios' ? 'app.simulator' : 'app.emulator', { device: target.device })
        : target.device,
    );
  }
  parts.push(target.os || PLATFORM[target.platform]);
  if (!isMobile(target) && target.app) parts.push(target.app);
  if (target.flutter) parts.push('Flutter');
  return parts.join(' · ');
}
