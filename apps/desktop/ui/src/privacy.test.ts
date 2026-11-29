// Product tests for usage data and long-term memory: the question of the first run, what the
// UI may send, the list of what is collected, and memory in Settings and the system prompt.
import { readdirSync, readFileSync } from 'node:fs';
import { join, relative, resolve } from 'node:path';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { collectedGroups, GROUP_OF, neverCollected, pastFields, supportFields, type TelemetrySchema } from './lib/collected';
import { answer, feature, setContext, track, UI_FEATURES, usePrivacy } from './lib/privacy';
import { isMemoryServer, useMemory } from './lib/memory';
import { footerFor, reachable, STEP_NAME, stepsFor } from './state/setup';
import { transport } from './transport';
import { MockTransport } from './transport/mock';

const SCHEMA_TEXT = readFileSync(resolve(__dirname, '../../../../telemetry/schema.json'), 'utf8');
const schema = JSON.parse(SCHEMA_TEXT) as TelemetrySchema;
const commands = (spy: { mock: { calls: unknown[][] } }) => spy.mock.calls.map((c) => (c[0] as { type: string }).type);
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));

/** The shared transport of the app runs on the demo data in tests; each test starts unasked. */
async function fresh(consent: 'unset' | 'on' | 'off' = 'unset') {
  usePrivacy.setState({ status: null, schema: null, sent: null, error: null });
  // The core has no command back to "not asked": the screen state stands for it.
  if (consent === 'unset') return usePrivacy.setState({ status: { consent: 'unset', install_id: null, pending: 0, last_sent_at: null, past: 'no' } });
  await transport.request({ type: 'SetTelemetryConsent', consent });
  await usePrivacy.getState().load();
}

describe('the question about usage data', () => {
  afterEach(() => vi.restoreAllMocks());

  it('cannot be passed without a choice: every later step leads back to it', () => {
    const steps = stepsFor({ cli: true, api: false }, true);
    expect(steps.slice(0, 2)).toEqual(['welcome', 'privacy']);
    for (const later of steps.slice(2)) expect(reachable(steps, later, false)).toBe('privacy');
    expect(reachable(steps, 'welcome', false)).toBe('welcome');
    expect(reachable(steps, 'project', true)).toBe('project');
  });

  it('offers neither Continue nor Skip on the question, so Enter does nothing and the answer is the way on', () => {
    for (const ready of [false, true]) {
      expect(footerFor('privacy', { ready, optional: false, imported: false, coreKeepsAnswer: true })).toEqual({ primary: null, skip: false });
    }
    // Every other step has its main button; only a core that cannot keep the answer opens the way without one.
    expect(footerFor('welcome', { ready: true, optional: false, imported: false, coreKeepsAnswer: true }).primary).not.toBeNull();
    expect(footerFor('memory', { ready: false, optional: true, imported: false, coreKeepsAnswer: true })).toEqual({ primary: { label: 'setup.continue', enabled: false }, skip: true });
    expect(footerFor('privacy', { ready: false, optional: false, imported: false, coreKeepsAnswer: false }).primary).toEqual({ label: 'setup.continue', enabled: true });
  });

  it('is answered no with one click, and is not asked again', async () => {
    const t = new MockTransport(0);
    const status = (await t.request({ type: 'GetTelemetry' })).telemetry;
    expect(status.consent).toBe('unset');
    const spy = vi.spyOn(transport, 'request');
    await fresh();
    spy.mockClear();
    await answer(false);
    expect(commands(spy)).toEqual(['SetTelemetryConsent']);
    expect(usePrivacy.getState().status).toMatchObject({ consent: 'off', install_id: null });
    // Decided: no step leads back to the question, and the same answer again sends nothing.
    const steps = stepsFor({ cli: false, api: true }, false);
    expect(reachable(steps, 'api', true)).toBe('api');
    spy.mockClear();
    await answer(false);
    expect(spy).not.toHaveBeenCalled();
  });

  it('keeps the install id when the same yes is given again on Run setup again', async () => {
    await fresh('on');
    const id = usePrivacy.getState().status?.install_id;
    expect(id).toMatch(/^[0-9a-f-]{36}$/);
    await answer(true);
    expect(usePrivacy.getState().status?.install_id).toBe(id);
  });
});

describe('what the UI sends', () => {
  let spy: ReturnType<typeof vi.spyOn>;
  beforeEach(() => {
    spy = vi.spyOn(transport, 'request');
  });
  afterEach(() => vi.restoreAllMocks());

  it('sends no events and no context while usage data is off or not chosen', async () => {
    for (const consent of ['unset', 'off'] as const) {
      await fresh(consent);
      spy.mockClear();
      track('onboarding_step', { step: 'welcome', action: 'shown' });
      track('onboarding_done', { seconds: 30, path_cli: true, path_api: false, imported_mcp: 0, imported_skills: 0, memory: false });
      track('app_start', { cold_start_ms: 500 });
      for (const f of UI_FEATURES) feature(f);
      setContext({ locale: 'en', channel: 'stable', theme: 'dark', close_to_tray: true, auto_update: true });
      await wait(0);
      expect(commands(spy)).toEqual([]);
    }
  });

  it('sends an event to the core once the user agreed', async () => {
    await fresh('on');
    spy.mockClear();
    feature('theme_switch');
    await wait(0);
    expect(spy).toHaveBeenCalledWith({ type: 'RecordTelemetryEvent', name: 'feature', props: [['name', 'theme_switch']] });
    const sent = (await transport.request({ type: 'GetTelemetrySent' })).sent;
    expect(sent.pending.map((p) => JSON.parse(p))).toContainEqual(expect.objectContaining({ name: 'feature', props: { name: 'theme_switch' } }));
  });

  it('sends usage data only through lib/privacy.ts, where the answer is checked', () => {
    const src = resolve(__dirname);
    const files = (dir: string): string[] => readdirSync(dir, { withFileTypes: true }).flatMap((d) => (d.isDirectory() ? files(join(dir, d.name)) : [join(dir, d.name)]));
    // The table of answers and the demo core name the commands without sending anything.
    const allowed = new Set(['lib/privacy.ts', 'protocol/types.ts', 'transport/mock.ts']);
    const offenders = files(src)
      .map((f) => relative(src, f).split('\\').join('/'))
      .filter((f) => /\.tsx?$/.test(f) && !f.endsWith('.test.ts') && !allowed.has(f))
      .filter((f) => /RecordTelemetryEvent|SetTelemetryContext/.test(readFileSync(join(src, f), 'utf8')));
    expect(offenders).toEqual([]);
  });

  it('names onboarding steps and features only as the schema lists them', () => {
    const steps = schema.events.onboarding_step.props.step.values ?? [];
    expect(Object.values(STEP_NAME).sort()).toEqual([...steps].sort());
    const features = schema.events.feature.props.name.values ?? [];
    for (const f of UI_FEATURES) expect(features).toContain(f);
  });
});

describe('the list of what is collected', () => {
  it('is built from telemetry/schema.json: every event once, in a group, with its text', () => {
    expect(Object.keys(GROUP_OF).sort()).toEqual(Object.keys(schema.events).sort());
    const items = collectedGroups(schema).flatMap((g) => g.items);
    const events = items.filter((i) => !['envelope', 'event', 'support', 'past'].includes(i.name));
    expect(events.map((e) => e.name).sort()).toEqual(Object.keys(schema.events).sort());
    for (const e of events) {
      const want = schema.events[e.name];
      expect(e.about).toBe(want.about);
      expect(e.values.map((v) => [v.name, v.about])).toEqual(Object.entries(want.props).map(([n, p]) => [n, p.about]));
    }
    // Values named by reference show the allowed list of the schema.
    const turn = events.find((e) => e.name === 'turn_done')!;
    expect(turn.values.find((v) => v.name === 'provider')?.values).toEqual(schema.enums.provider);
    // What every batch carries is listed too, the app values included.
    const envelope = items.find((i) => i.name === 'envelope')!;
    expect(envelope.values.map((v) => v.name)).toEqual(expect.arrayContaining(['install_id', 'sent_at', 'app.version', 'app.os', 'app.locale']));
  });

  it('ends with what goes besides usage data: a message to support and the summary of past usage', () => {
    const groups = collectedGroups(schema);
    expect(groups.slice(-2).map((g) => g.id)).toEqual(['support', 'past']);
    // Word for word from the schema; the end to end test compares the names with what the core sends.
    const [support, past] = groups.slice(-2).map((g) => g.items[0]);
    expect(support.about).toBe(schema.support?.about);
    expect(supportFields(schema).map((f) => [f.name, f.about])).toEqual(Object.entries(schema.support?.fields ?? {}).map(([n, p]) => [n, p.about]));
    expect(support.values.map((v) => v.name)).toEqual(['install_id', 'name', 'email', 'message', 'image', 'app_version', 'os', 'terms_version', 'privacy_version', 'challenge', 'nonce']);
    expect(past.about).toBe(schema.summary?.about);
    expect(pastFields(schema).map((f) => f.name)).toEqual(['install_id', 'days.date', 'days.sessions', 'days.turns', 'days.minutes_open', 'days.engines', 'days.models']);
    // Engines are listed with the values the server takes.
    expect(pastFields(schema).find((f) => f.name === 'days.engines')?.values).toEqual(schema.enums.engine);
  });

  it('shows the never collected list word for word from the schema', () => {
    expect(neverCollected(schema)).toEqual(schema.never);
    // The list is about usage data; a name and an email go only in a message to support.
    expect(schema.never_about).toMatch(/usage data/i);
    expect(schema.never_about).toMatch(/support/i);
    expect(schema.never.join(' ')).toMatch(/email addresses \(these go only in a message to support/);
    expect(schema.never.length).toBeGreaterThan(0);
  });

  it('is the same schema the core hands to the screens', async () => {
    const t = new MockTransport(0);
    expect((await t.request({ type: 'GetTelemetrySchema' })).schema).toBe(SCHEMA_TEXT);
  });
});

describe('long-term memory', () => {
  it('goes from off through the browser sign-in to connected, and back to off', async () => {
    const t = new MockTransport(0);
    expect((await t.request({ type: 'GetMemory' })).memory).toMatchObject({ state: 'off', tools: [], url: 'https://gaim.tech/mcp' });
    expect((await t.request({ type: 'EnableMemory' })).memory).toMatchObject({ state: 'signing_in', sign_in_url: expect.stringContaining('gaim.tech') });
    await wait(5);
    const on = (await t.request({ type: 'GetMemory' })).memory;
    expect(on.state).toBe('connected');
    expect(on.tools.length).toBeGreaterThan(0);
    expect((await t.request({ type: 'DisableMemory' })).memory.state).toBe('off');
  });

  it('signs in again when the sign-in expired', async () => {
    const t = new MockTransport(0);
    t.memory.state = 'expired';
    expect((await t.request({ type: 'ReconnectMemory' })).memory.state).toBe('signing_in');
    await wait(5);
    expect((await t.request({ type: 'GetMemory' })).memory.state).toBe('connected');
  });

  it('follows the sign-in on screen until the core says it is connected', async () => {
    useMemory.setState({ status: null, error: null });
    await useMemory.getState().enable();
    expect(useMemory.getState().status?.state).toBe('signing_in');
    await wait(2600);
    expect(useMemory.getState().status?.state).toBe('connected');
    await useMemory.getState().disable();
    expect(useMemory.getState().status?.state).toBe('off');
  });

  it('puts its block into the system prompt, where it is turned off, edited and reset', async () => {
    const t = new MockTransport(0);
    const session = (await t.request({ type: 'ListSessions' })).sessions[0].id;
    const ids = async () => (await t.request({ type: 'GetSystemPrompt', session_id: session })).prompt.blocks.map((b) => b.id);
    const memoryText = async () => (await t.request({ type: 'GetSystemPrompt', session_id: session })).prompt.blocks.find((b) => b.id === 'memory')?.text;
    expect(await ids()).not.toContain('memory');
    await t.request({ type: 'EnableMemory' });
    await wait(5);
    expect(await ids()).toEqual(['base', 'memory', 'project', 'environment']);
    await t.request({ type: 'SetMemoryPrompt', text: 'Remember the release dates.' });
    expect(await memoryText()).toBe('Remember the release dates.');
    await t.request({ type: 'SetMemoryInPrompt', enabled: false });
    expect(await ids()).not.toContain('memory');
    expect((await t.request({ type: 'GetMemory' })).memory.prompt).toBe('Remember the release dates.');
    await t.request({ type: 'SetMemoryInPrompt', enabled: true });
    await t.request({ type: 'SetMemoryPrompt', text: null });
    expect(await memoryText()).toBe((await t.request({ type: 'GetMemory' })).memory.default_prompt);
  });

  it('reaches a CLI agent as tools only, and is not a second connector', async () => {
    const t = new MockTransport(0);
    await t.request({ type: 'EnableMemory' });
    await wait(5);
    const { session } = await t.request({ type: 'CreateSession', project_path: 'C:\\dev\\henia', agent_id: 'claude-code' });
    expect(session.info.engine.memory).toBe('tools_only');
    expect(isMemoryServer('https://gaim.tech/mcp/')).toBe(true);
    expect(isMemoryServer('https://example.com/mcp')).toBe(false);
  });
});
