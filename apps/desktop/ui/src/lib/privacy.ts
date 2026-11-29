// Usage data: the user's choice, what waits to be sent and what was sent, from the core.
// Every event of the UI goes through `track`, which sends nothing unless the user agreed.
import { create } from 'zustand';
import type { TelemetryContext } from '@protocol/TelemetryContext';
import type { TelemetrySent } from '@protocol/TelemetrySent';
import type { TelemetryStatus } from '@protocol/TelemetryStatus';
import type { TelemetryValue } from '@protocol/TelemetryValue';
import { transport } from '../transport';
import type { TelemetrySchema } from './collected';

interface PrivacyState {
  status: TelemetryStatus | null;
  schema: TelemetrySchema | null;
  sent: TelemetrySent | null;
  error: string | null;
  /** The summary of past usage exactly as it would go out now. */
  past: string | null;
  load(): Promise<TelemetryStatus | null>;
  loadSchema(): Promise<void>;
  loadSent(): Promise<void>;
  setConsent(on: boolean): Promise<void>;
  resetId(): Promise<void>;
  loadPast(): Promise<void>;
  /** Yes to usage data, and to the summary of past usage when `past`. */
  agree(past: boolean): Promise<void>;
}

const message = (e: unknown) => (e instanceof Error ? e.message : String(e));

export const usePrivacy = create<PrivacyState>((set, get) => ({
  status: null,
  schema: null,
  sent: null,
  error: null,
  past: null,
  async load() {
    try {
      const { telemetry } = await transport.request({ type: 'GetTelemetry' });
      set({ status: telemetry, error: null });
      return telemetry;
    } catch (e) {
      set({ error: message(e) });
      return null;
    }
  },
  async loadSchema() {
    if (get().schema) return;
    try {
      const { schema } = await transport.request({ type: 'GetTelemetrySchema' });
      set({ schema: JSON.parse(schema) as TelemetrySchema });
    } catch (e) {
      set({ error: message(e) });
    }
  },
  async loadSent() {
    try {
      set({ sent: (await transport.request({ type: 'GetTelemetrySent' })).sent });
    } catch (e) {
      set({ error: message(e) });
    }
  },
  async setConsent(on) {
    const { telemetry } = await transport.request({ type: 'SetTelemetryConsent', consent: on ? 'on' : 'off' });
    set({ status: telemetry, error: null });
    if (get().sent) await get().loadSent();
  },
  async loadPast() {
    try {
      set({ past: (await transport.request({ type: 'GetTelemetryPast' })).body });
    } catch (e) {
      set({ error: message(e) });
    }
  },
  async agree(past) {
    if (get().status?.consent !== 'on') await get().setConsent(true);
    if (past) set({ status: (await transport.request({ type: 'SetTelemetryPast', send: true })).telemetry });
  },
  async resetId() {
    set({ status: (await transport.request({ type: 'ResetTelemetryId' })).telemetry });
    if (get().sent) await get().loadSent();
  },
}));

/**
 * The answer to the question of the first run, in one step. The same answer again sends
 * nothing to the core: a second yes would make a new install id.
 */
export async function answer(on: boolean) {
  const { status, setConsent } = usePrivacy.getState();
  if (status?.consent !== (on ? 'on' : 'off')) await setConsent(on);
}

const allowed = () => usePrivacy.getState().status?.consent === 'on';

/** The only way the UI sends an event. Before the user agreed, and after a no, it does nothing at all. */
export function track(name: string, props: Record<string, TelemetryValue> = {}) {
  if (!allowed()) return;
  void transport.request({ type: 'RecordTelemetryEvent', name, props: Object.entries(props) }).catch(() => undefined);
}

/** What only the UI knows and the batches need; also only while the user agreed. */
export function setContext(context: TelemetryContext) {
  if (!allowed()) return;
  void transport.request({ type: 'SetTelemetryContext', context }).catch(() => undefined);
}

/** The features only the UI sees; the core counts the rest itself. */
export const UI_FEATURES = ['theme_switch', 'tray_open', 'setup_again'] as const;
export const feature = (name: (typeof UI_FEATURES)[number]) => track('feature', { name });

export { PRIVACY_URL } from './server';
