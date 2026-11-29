// Product tests for the support form and the summary of past usage: what keeps the form
// from going, which images it takes, what it remembers, the order of the yes and the opt-in,
// and a clear line for every answer of the server.
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { SupportOutcome } from '@protocol/SupportOutcome';
import { t } from './i18n';
import { usePrivacy } from './lib/privacy';
import {
  checkForm, emailOk, imageProblem, keepContact, outcomeField, outcomeText, recallContact, sendSupport,
  toBase64, MAX_IMAGE_BYTES, PRIVACY_VERSION, TERMS_VERSION,
} from './lib/support';
import { transport } from './transport';
import type { ReactElement, ReactNode } from 'react';
import type { SupportDiagnosticsPreview } from '@protocol/SupportDiagnosticsPreview';
import { Support, SupportDiagnostics } from './screens/Support';
import { prepareSupportDiagnostics } from './lib/support';

const hooks = vi.hoisted(() => ({ slots: [] as unknown[], cursor: 0, effects: [] as (() => void)[], cleanup: new Map<number, () => void>() }));
vi.mock('./screens/Settings', () => ({ Page: () => null }));
vi.mock('./state/spaces', () => ({ useSpaces: (select: (state: { profiles: [] }) => unknown) => select({ profiles: [] }) }));
vi.mock('react', async original => ({
  ...await original<typeof import('react')>(),
  useRef: (value: unknown) => { const i = hooks.cursor++; return hooks.slots[i] ??= { current: value }; },
  useState: (value: unknown) => {
    const i = hooks.cursor++;
    if (!(i in hooks.slots)) hooks.slots[i] = typeof value === 'function' ? value() : value;
    return [hooks.slots[i], (next: unknown) => { hooks.slots[i] = typeof next === 'function' ? next(hooks.slots[i]) : next; }];
  },
  useEffect: (callback: () => void | (() => void), deps: unknown[]) => {
    const i = hooks.cursor++, before = hooks.slots[i] as unknown[] | undefined;
    hooks.slots[i] = deps;
    if (!before || deps.some((v, n) => v !== before[n])) hooks.effects.push(() => {
      hooks.cleanup.get(i)?.(); hooks.cleanup.delete(i);
      const cleanup = callback(); if (cleanup) hooks.cleanup.set(i, cleanup);
    });
  },
}));

const preview = (): SupportDiagnosticsPreview => ({ id: 'a'.repeat(32), created_at: Date.now(), expires_at: Date.now() + 600_000, bytes: 123, sha256: 'b'.repeat(64), sources: [{ kind: 'desktop', status: 'ready', records: 2 }, { kind: 'office', status: 'unavailable', records: 0 }] });
type Element = ReactElement<Record<string, unknown>>;
function elements(node: ReactNode): Element[] {
  if (Array.isArray(node)) return node.flatMap(elements);
  if (!node || typeof node !== 'object' || !('props' in node)) return [];
  const el = node as Element;
  return [el, ...elements(el.props.children as ReactNode)];
}

describe('manual diagnostic package consent in the actual Support component', () => {
  afterEach(() => {
    for (const cleanup of hooks.cleanup.values()) cleanup();
    hooks.cleanup.clear(); hooks.slots = []; hooks.effects = []; hooks.cursor = 0;
    vi.restoreAllMocks(); vi.useRealTimers();
    vi.unstubAllGlobals();
  });
  function fixture() {
    const onChange = vi.fn();
    let key = 0;
    const render = (reset = 0) => {
      if (reset !== key) {
        for (const cleanup of hooks.cleanup.values()) cleanup();
        hooks.cleanup.clear(); hooks.slots = []; hooks.effects = []; key = reset;
      }
      hooks.cursor = 0;
      const tree = SupportDiagnostics({ spaces: [{ id: 'c'.repeat(32), name: 'Fixture Office' }], disabled: false, onChange });
      hooks.effects.splice(0).forEach(run => run());
      return elements(tree);
    };
    return { onChange, render };
  }
  it('prepares only on a click, shows partial sources, and sends only after a separate unchecked consent', async () => {
    const p = preview(), spy = vi.spyOn(transport, 'request').mockResolvedValue({ preview: p } as never);
    const f = fixture(); let tree = f.render();
    expect(spy).not.toHaveBeenCalled();
    await (tree.find(e => e.type === 'button')!.props.onClick as () => void)();
    await vi.waitFor(() => expect(spy).toHaveBeenCalled());
    tree = f.render();
    expect(spy).toHaveBeenCalledWith({ type: 'PrepareSupportDiagnostics', space_id: null });
    expect(tree.find(e => e.type === 'input')!.props.checked).toBe(false);
    expect(tree.filter(e => e.type === 'li')).toHaveLength(2);
    expect(tree.some(e => e.type === 'p' && JSON.stringify(e.props.children).includes(p.sha256))).toBe(true);
    expect(f.onChange).toHaveBeenLastCalledWith(null);
    spy.mockResolvedValue({ outcome: { result: 'sent', id: 'ticket' } } as never);
    await sendSupport(good, []);
    expect(spy.mock.calls.at(-1)?.[0]).toMatchObject({ request: { images: [] } });
    expect(spy.mock.calls.at(-1)?.[0]).not.toHaveProperty('request.diagnostics_id');
    (tree.find(e => e.type === 'input')!.props.onChange as (e: unknown) => void)({ target: { checked: true } });
    expect(f.onChange).toHaveBeenLastCalledWith(p);
    await sendSupport(good, [], p);
    expect(spy.mock.calls.at(-1)?.[0]).toHaveProperty('request.diagnostics_id', p.id);
    (tree.find(e => e.type === 'input')!.props.onChange as (e: unknown) => void)({ target: { checked: false } });
    expect(f.onChange).toHaveBeenLastCalledWith(null);
  });
  it('invalidates consent on Office change and ignores a late preparation for the old selection', async () => {
    let release!: (value: unknown) => void;
    vi.spyOn(transport, 'request').mockImplementation(() => new Promise(resolve => { release = resolve as typeof release; }) as never);
    const f = fixture(); let tree = f.render();
    (tree.find(e => e.type === 'button')!.props.onClick as () => void)();
    await vi.waitFor(() => expect(release).toBeTypeOf('function'));
    (tree.find(e => e.type === 'select')!.props.onChange as (e: unknown) => void)({ target: { value: 'c'.repeat(32) } });
    release({ preview: preview() }); await Promise.resolve(); await Promise.resolve();
    tree = f.render();
    expect(tree.some(e => e.type === 'input')).toBe(false);
    expect(f.onChange).toHaveBeenLastCalledWith(null);
  });
  it('clears preview and consent after success so a second send has no hidden attachment or checked checkbox', async () => {
    const p = preview(), spy = vi.spyOn(transport, 'request').mockResolvedValue({ preview: p } as never);
    const f = fixture(); let tree = f.render();
    (tree.find(e => e.type === 'button')!.props.onClick as () => void)();
    await vi.waitFor(() => expect(spy).toHaveBeenCalled()); tree = f.render();
    (tree.find(e => e.type === 'input')!.props.onChange as (e: unknown) => void)({ target: { checked: true } });
    spy.mockResolvedValue({ outcome: { result: 'sent', id: 'first' } } as never);
    await sendSupport(good, [], f.onChange.mock.calls.at(-1)![0]);
    expect(spy.mock.calls.at(-1)?.[0]).toHaveProperty('request.diagnostics_id', p.id);
    f.onChange(null); tree = f.render(1);
    expect(tree.some(e => e.type === 'input' || e.type === 'li')).toBe(false);
    expect(f.onChange).toHaveBeenLastCalledWith(null);
    await sendSupport(good, [], f.onChange.mock.calls.at(-1)![0]);
    expect(spy.mock.calls.at(-1)?.[0]).not.toHaveProperty('request.diagnostics_id');
    expect(commands(spy).filter(type => type === 'PrepareSupportDiagnostics')).toHaveLength(1);
    spy.mockResolvedValue({ preview: p } as never);
    (tree.find(e => e.type === 'button')!.props.onClick as () => void)();
    await vi.waitFor(() => expect(commands(spy).filter(type => type === 'PrepareSupportDiagnostics')).toHaveLength(2));
    tree = f.render(1);
    expect(tree.find(e => e.type === 'input')!.props.checked).toBe(false);
  });
  it('the actual parent form advances reset only after success and omits diagnostics on its next send', async () => {
    vi.stubGlobal('document', { addEventListener: vi.fn(), removeEventListener: vi.fn() });
    const spy = vi.spyOn(transport, 'request').mockResolvedValue({ outcome: { result: 'sent', id: 'ticket' } } as never);
    const formElement = elements(Support()).find(e => typeof e.type === 'function' && e.type.name === 'Form')!;
    const Form = formElement.type as () => ReactNode;
    const render = () => {
      hooks.cursor = 0;
      const tree = elements(Form()); hooks.effects.splice(0).forEach(run => run()); return tree;
    };
    const change = (id: string, target: Record<string, unknown>) => {
      (render().find(e => e.props.id === id)!.props.onChange as (e: unknown) => void)({ target });
    };
    const diagnostic = () => render().find(e => e.type === SupportDiagnostics)!;
    change('support-name', { value: good.name }); change('support-email', { value: good.email });
    change('support-message', { value: good.message }); change('support-terms', { checked: true });
    const originalKey = diagnostic().key;
    (diagnostic().props.onChange as (p: SupportDiagnosticsPreview) => void)(preview());
    const submit = async () => {
      (render().find(e => e.type === 'form')!.props.onSubmit as (e: unknown) => void)({ preventDefault() {} });
      await vi.waitFor(() => expect(render().some(e => e.props.className === 'stack support-done')).toBe(true));
    };
    await submit();
    expect(spy.mock.calls.at(-1)?.[0]).toHaveProperty('request.diagnostics_id', 'a'.repeat(32));
    (render().find(e => e.type === 'button')!.props.onClick as () => void)();
    expect(diagnostic().key).not.toBe(originalKey);
    expect(diagnostic().key).toBe('1');
    change('support-message', { value: 'Second explicit support request' }); change('support-terms', { checked: true });
    await submit();
    expect(spy.mock.calls.at(-1)?.[0]).not.toHaveProperty('request.diagnostics_id');
    expect(commands(spy)).toEqual(['SendSupport', 'SendSupport']);
  });
  it('expires consent and blocks stale IDs before SendSupport, while ordinary support stays available', async () => {
    vi.useFakeTimers();
    const p = preview(), spy = vi.spyOn(transport, 'request').mockResolvedValue({ preview: p } as never);
    const f = fixture(); let tree = f.render();
    (tree.find(e => e.type === 'button')!.props.onClick as () => void)();
    await vi.advanceTimersByTimeAsync(0); tree = f.render();
    (tree.find(e => e.type === 'input')!.props.onChange as (e: unknown) => void)({ target: { checked: true } });
    await vi.advanceTimersByTimeAsync(600_001); tree = f.render();
    expect(tree.some(e => e.type === 'input')).toBe(false);
    expect(f.onChange).toHaveBeenLastCalledWith(null);
    spy.mockClear();
    spy.mockResolvedValue({ outcome: { result: 'sent', id: 'ticket' } } as never);
    expect(await sendSupport(good, [], p)).toMatchObject({ result: 'invalid', field: 'diagnostics' });
    expect(spy).not.toHaveBeenCalled();
  });
  it('handles unsupported preparation without sending or turning on telemetry', async () => {
    const spy = vi.spyOn(transport, 'request').mockRejectedValue(new Error('unsupported'));
    await expect(prepareSupportDiagnostics(null)).rejects.toThrow('unsupported');
    expect(spy).toHaveBeenCalledTimes(1);
    expect(spy).toHaveBeenCalledWith({ type: 'PrepareSupportDiagnostics', space_id: null });
    spy.mockClear();
    const f = fixture(); let tree = f.render();
    (tree.find(e => e.type === 'button')!.props.onClick as () => void)();
    await vi.waitFor(() => expect(spy).toHaveBeenCalledTimes(1));
    tree = f.render();
    expect(tree.some(e => e.props.role === 'status')).toBe(true);
    expect(tree.some(e => e.type === 'input')).toBe(false);
    expect(f.onChange).toHaveBeenLastCalledWith(null);
  });
});

const commands = (spy: { mock: { calls: unknown[][] } }) => spy.mock.calls.map((c) => (c[0] as { type: string }).type);
const good = { name: 'Ann Example', email: 'ann@example.test', message: 'It stops when I open a project.', accepted: true };

async function consent(on: boolean) {
  await transport.request({ type: 'SetTelemetryConsent', consent: on ? 'on' : 'off' });
  await usePrivacy.getState().load();
}

describe('the support form', () => {
  afterEach(() => vi.restoreAllMocks());

  it('does not go without a name, a valid email, a message and the accepted terms, and says why per field', () => {
    expect(checkForm(good)).toEqual({});
    expect(checkForm({ name: ' ', email: '', message: '', accepted: false })).toEqual({
      name: 'support.err.nameEmpty',
      email: 'support.err.emailEmpty',
      message: 'support.err.messageEmpty',
      terms: 'support.err.terms',
    });
    expect(checkForm({ ...good, email: 'ann@example' }).email).toBe('support.err.emailBad');
    expect(checkForm({ ...good, name: 'x'.repeat(101) }).name).toBe('support.err.nameLong');
    expect(checkForm({ ...good, message: 'x'.repeat(10_001) }).message).toBe('support.err.messageLong');
  });

  it('checks an address the way the core does', () => {
    for (const ok of ['ann@example.test', 'a.b+c@mail.example.test']) expect(emailOk(ok)).toBe(true);
    for (const bad of ['ann@example', 'a b@example.test', '@example.test', 'ann@@example.test', 'ann@.test', 'ann@test.', 'a&b@example.test', 'ann@exa_mple.test', `${'a'.repeat(250)}@x.test`]) expect(emailOk(bad)).toBe(false);
  });

  it('takes up to five PNG, JPEG or WebP images of 5 MB each and names the problem otherwise', () => {
    expect(imageProblem({ type: 'image/png', size: 1000 }, 0)).toBeNull();
    expect(imageProblem({ type: 'image/webp', size: MAX_IMAGE_BYTES }, 4)).toBeNull();
    expect(imageProblem({ type: 'image/jpeg', size: MAX_IMAGE_BYTES + 1 }, 0)).toBe('support.err.imageSize');
    expect(imageProblem({ type: 'image/gif', size: 10 }, 0)).toBe('support.err.imageType');
    expect(imageProblem({ type: 'image/png', size: 10 }, 5)).toBe('support.err.imageCount');
    expect(t('support.err.imageType', { name: 'a.gif' })).toContain('a.gif');
  });

  it('turns the bytes of a large image into base64 that decodes back to them', () => {
    const bytes = new Uint8Array(100_000).map((_, i) => i % 251);
    expect(Buffer.from(toBase64(bytes), 'base64').equals(Buffer.from(bytes))).toBe(true);
  });

  it('remembers the name and email for the next message, never the message', () => {
    const kept = new Map<string, string>();
    vi.stubGlobal('localStorage', { getItem: (k: string) => kept.get(k) ?? null, setItem: (k: string, v: string) => void kept.set(k, v) });
    keepContact(' Ann Example ', 'ann@example.test ');
    expect(recallContact()).toEqual({ name: 'Ann Example', email: 'ann@example.test' });
    expect([...kept.values()].join()).not.toContain('project');
    vi.unstubAllGlobals();
    // Without storage the form just starts empty.
    expect(recallContact()).toEqual({ name: '', email: '' });
  });

  it('goes whatever the user chose about usage data, with the accepted versions', async () => {
    await consent(false);
    expect((await sendSupport(good, [])).result).toBe('sent');
    await consent(true);
    const spy = vi.spyOn(transport, 'request');
    expect((await sendSupport(good, [{ id: 'i', name: 'a.png', type: 'image/png', size: 3, data: 'AAAA', preview: '' }])).result).toBe('sent');
    expect(spy).toHaveBeenCalledWith({
      type: 'SendSupport',
      request: { name: 'Ann Example', email: 'ann@example.test', message: good.message, terms_version: TERMS_VERSION, privacy_version: PRIVACY_VERSION, images: [{ name: 'a.png', data: 'AAAA' }] },
    });
  });

  it('has a clear line for every answer that is not a success, and marks the field the server named', () => {
    const answers: SupportOutcome[] = [
      { result: 'invalid', field: 'email', error: 'bad' },
      { result: 'invalid', field: 'image', error: 'bad' },
      { result: 'invalid', field: 'app_version', error: 'missing' },
      { result: 'too_large' },
      { result: 'too_many' },
      { result: 'unreachable' },
      { result: 'failed', status: 502 },
    ];
    const lines = answers.map((o) => {
      const { key, params } = outcomeText(o);
      return t(key, params);
    });
    for (const line of lines) expect(line.length).toBeGreaterThan(20);
    expect(new Set(lines).size).toBe(lines.length);
    expect(lines.at(-1)).toContain('502');
    expect(outcomeField(answers[0])).toBe('email');
    expect(outcomeField(answers[3])).toBeNull();
  });
});

describe('the summary of past usage', () => {
  afterEach(() => vi.restoreAllMocks());

  it('is off unless ticked, and goes after the yes, never before it', async () => {
    await consent(false);
    const spy = vi.spyOn(transport, 'request');
    await usePrivacy.getState().agree(false);
    expect(commands(spy)).toEqual(['SetTelemetryConsent']);
    expect(usePrivacy.getState().status?.past).toBe('no');

    await consent(false);
    spy.mockClear();
    await usePrivacy.getState().agree(true);
    expect(commands(spy)).toEqual(['SetTelemetryConsent', 'SetTelemetryPast']);
    expect(usePrivacy.getState().status).toMatchObject({ consent: 'on', past: 'wanted' });

    // A no forgets it.
    await consent(false);
    expect(usePrivacy.getState().status?.past).toBe('no');
  });

  it('shows the body that would go out: days before the yes, counts only', async () => {
    await usePrivacy.getState().loadPast();
    const body = JSON.parse(usePrivacy.getState().past ?? '{}') as { install_id: unknown; days: Record<string, unknown>[] };
    expect(Object.keys(body).sort()).toEqual(['days', 'install_id']);
    // Local days, as the core and the demo core name them.
    const d = new Date();
    const today = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, '0')}-${String(d.getDate()).padStart(2, '0')}`;
    for (const day of body.days) {
      expect(String(day.date) < today).toBe(true);
      for (const key of Object.keys(day)) expect(['date', 'sessions', 'turns', 'minutes_open', 'engines', 'models']).toContain(key);
      // Engines as the server takes them.
      for (const engine of Object.keys((day.engines ?? {}) as object)) expect(['native', 'acp']).toContain(engine);
    }
  });
});
