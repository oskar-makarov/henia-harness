import { agentOn, setAgentOn, usableAgents } from '../lib/agentPrefs';
import { onCard } from '../lib/card';
import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import type { AgentInfo } from '@protocol/AgentInfo';
import type { RegistryAgent } from '@protocol/RegistryAgent';
import type { ProviderPreset } from '@protocol/ProviderPreset';
import type { InventoryItem } from '@protocol/InventoryItem';
import type { ImportChoice } from '@protocol/ImportChoice';
import type { ImportResult } from '@protocol/ImportResult';
import type { PermissionMode } from '../protocol/types';
import { errorKind } from '../protocol/tools';
import { useApp } from '../state/store';
import { isDesktop, transport } from '../transport';
import { t, type Key } from '../i18n';
import { cx, fmtDuration } from '../lib/format';
import { pickFolder, projectName } from '../lib/folder';
import { shell } from '../lib/shell';
import { isSignInError, startSignIn, useSignIn } from '../lib/signin';
import { useUpdates } from '../lib/updates';
import { dataFolder, problemText } from '../lib/dataFolder';
import { ModelPicker } from '../components/ModelPicker';
import { LanguageMenu, Toggle } from '../components/rows';
import { footerFor, FRESH, reachable, readSetup, STEP_NAME, stepsFor, writeSetup, type Setup, type StepId } from '../state/setup';
import { answer, track, usePrivacy } from '../lib/privacy';
import { useMemory } from '../lib/memory';
import { CollectedList } from '../components/Collected';
import { MemoryCard } from '../components/MemoryCard';
import { Icon, IconButton, Mark, Modal } from '../components/ui';
import { Fold } from '../components/Fold';

const TITLES: Record<StepId, { title: Key; note: Key }> = {
  welcome: { title: 'setup.welcome', note: 'setup.welcomeNote' },
  privacy: { title: 'setup.privacyStep', note: 'setup.privacyStepNote' },
  how: { title: 'setup.how', note: 'setup.howNote' },
  agents: { title: 'setup.agents', note: 'setup.agentsNote' },
  api: { title: 'setup.api', note: 'setup.apiNote' },
  defaults: { title: 'setup.defaults', note: 'setup.defaultsNote' },
  memory: { title: 'setup.memory', note: 'setup.memoryNote' },
  import: { title: 'setup.import', note: 'setup.importNote' },
  project: { title: 'setup.project', note: 'setup.projectNote' },
  done: { title: 'setup.done', note: 'setup.doneNote' },
};

/** What was found in the background while the user reads the first screen. */
interface Found {
  agents: AgentInfo[] | null;
  registry: RegistryAgent[] | null;
  presets: ProviderPreset[] | null;
  inventory: InventoryItem[] | null;
  notes: string[];
}

function useDiscovery() {
  const [found, setFound] = useState<Found>({ agents: null, registry: null, presets: null, inventory: null, notes: [] });
  const reload = useCallback(() => {
    void transport.request({ type: 'DetectAgents' }).then((r) => setFound((f) => ({ ...f, agents: r.agents })), () => setFound((f) => ({ ...f, agents: [] })));
  }, []);
  useEffect(() => {
    reload();
    void transport.request({ type: 'GetAgentRegistry', refresh: false }).then((r) => setFound((f) => ({ ...f, registry: r.registry.agents })), () => setFound((f) => ({ ...f, registry: [] })));
    void transport.request({ type: 'ListProviderPresets' }).then((r) => setFound((f) => ({ ...f, presets: r.presets })), () => setFound((f) => ({ ...f, presets: [] })));
    void transport.request({ type: 'ImportInventory', project_path: null }).then((r) => setFound((f) => ({ ...f, inventory: r.items, notes: r.notes })), () => setFound((f) => ({ ...f, inventory: [] })));
  }, [reload]);
  return { found, reload };
}

// ---------- Steps ----------

function Welcome() {
  const theme = useApp((s) => s.theme);
  const toggleTheme = useApp((s) => s.toggleTheme);
  const portable = useUpdates((s) => s.view?.portable) ?? false;
  return (
    <div className="onb-welcome">
      <span className="onb-mark"><Mark /></span>
      <h2>{t('setup.hello')}</h2>
      <p className="onb-lead">{t('setup.what')}</p>
      <div className="onb-flow" aria-hidden="true">
        <span className="onb-node"><span className="tool-ic k-sea"><Icon name="term" /></span>{t('setup.flow.agents')}</span>
        <Icon name="arrow" size="sm" />
        <span className="onb-node"><span className="tool-ic k-acc"><Icon name="eye" /></span>{t('app.name')}</span>
        <Icon name="arrow" size="sm" />
        <span className="onb-node"><span className="tool-ic k-plum"><Icon name="folder" /></span>{t('setup.flow.project')}</span>
      </div>
      <p className="row gap-1 onb-privacy"><Icon name="lock" size="sm" />{t('setup.privacy')}</p>
      {portable && <p className="row gap-1 xs t3"><Icon name="folder" size="sm" />{t('setup.portable')}</p>}
      <RestoreHint />
      <div className="row gap-2 onb-prefs">
        <LanguageMenu />
        <div className="seg" role="group" aria-label={t('setup.theme')}>
          <button type="button" className={cx(theme === 'light' && 'on')} aria-pressed={theme === 'light'} onClick={() => theme !== 'light' && toggleTheme()}><Icon name="sun" size="sm" />{t('setup.light')}</button>
          <button type="button" className={cx(theme === 'dark' && 'on')} aria-pressed={theme === 'dark'} onClick={() => theme !== 'dark' && toggleTheme()}><Icon name="moon" size="sm" />{t('setup.dark')}</button>
        </div>
      </div>
    </div>
  );
}

/**
 * A data folder Henia found empty: a first start, or data moved away by hand. The data can
 * be opened from where it is now, without copying.
 */
function RestoreHint() {
  const [fresh, setFresh] = useState(false);
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState<string | null>(null);
  useEffect(() => {
    if (!isDesktop) return;
    dataFolder.info().then((i) => setFresh(i.fresh && i.source !== 'env' && i.source !== 'exe'), () => undefined);
  }, []);
  if (!fresh && !new URLSearchParams(globalThis.location?.search ?? '').has('restore')) return null;
  const restore = async () => {
    const folder = await pickFolder(t('data.pickAttach'));
    if (!folder) return;
    setBusy(true);
    setProblem(null);
    try {
      const check = await dataFolder.checkAttach(folder);
      if (check.problem) setProblem(problemText(check.problem));
      else await dataFolder.attach(folder);
    } catch (e) {
      setProblem(String(e));
    }
    setBusy(false);
  };
  return (
    <div className="stack onb-restore">
      <p className="row gap-1 xs t2">
        <Icon name="restore" size="sm" />
        <span className="grow">{t('data.restoreHint')}</span>
        <button type="button" className="btn btn-ghost btn-sm" disabled={busy} onClick={() => void restore()}>{busy && <span className="spin" />}{t('data.restore')}</button>
      </p>
      {problem && <p className="alert bad xs" role="alert">{problem}</p>}
    </div>
  );
}

/**
 * The question about usage data, before anything is sent. Two answers of the same size, no
 * answer chosen in advance, and the choice itself moves on: there is no Continue here.
 */
function Consent({ onChoose }: { onChoose: (on: boolean) => Promise<void> }) {
  const status = usePrivacy((st) => st.status);
  const schema = usePrivacy((st) => st.schema);
  const [open, setOpen] = useState(false);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState('');
  const current = status?.consent === 'on' ? true : status?.consent === 'off' ? false : null;
  useEffect(() => {
    if (open) void usePrivacy.getState().loadSchema();
  }, [open]);
  const choose = async (on: boolean) => {
    setBusy(true);
    setFailed('');
    try {
      await onChoose(on);
    } catch (error) {
      setFailed(t('consent.failed', { message: error instanceof Error ? error.message : String(error) }));
    }
    setBusy(false);
  };
  return (
    <div className={cx('onb-consent', open && 'open')}>
      <span className="onb-mark"><Icon name="chart" /></span>
      <h2>{t('consent.title')}</h2>
      <p className="onb-lead">{t('consent.text')}</p>
      <div className="consent-btns" role="group" aria-label={t('consent.title')}>
        <button type="button" className="btn btn-primary btn-lg" aria-pressed={current === true} disabled={busy} onClick={() => void choose(true)}>{current === true && <Icon name="check" />}{t('consent.yes')}</button>
        <button type="button" className="btn btn-secondary btn-lg" aria-pressed={current === false} disabled={busy} onClick={() => void choose(false)}>{current === false && <Icon name="check" />}{t('consent.no')}</button>
      </div>
      {current !== null && <p className="xs t2 row gap-1"><Icon name="info" size="sm" />{t('consent.current')}: {t(current ? 'consent.yes' : 'consent.no')}</p>}
      {failed && <p className="xs del" role="alert">{failed}</p>}
      <p className="xs t3 row gap-1"><Icon name="sliders" size="sm" />{t('consent.later')}</p>
      <button type="button" className="btn btn-ghost btn-sm consent-see" aria-expanded={open} onClick={() => setOpen(!open)}><Icon name={open ? 'up' : 'down'} size="sm" />{t(open ? 'consent.hide' : 'consent.see')}</button>
      {open && (schema ? <div className="consent-list"><CollectedList schema={schema} /></div> : <p className="row gap-1 t3"><span className="spin" />{t('setup.looking')}</p>)}
    </div>
  );
}

function PathCard(p: { on: boolean; icon: string; cat: string; title: Key; note: Key; means: Key; onToggle: () => void; children?: ReactNode }) {
  return (
    <div className={cx('onb-path nest clk', p.on && 'on')} onClick={onCard(p.onToggle)}>
      <button type="button" role="checkbox" aria-checked={p.on} className="onb-path-h" onClick={p.onToggle}>
        <span className={cx('tool-ic', p.cat)}><Icon name={p.icon} /></span>
        <span className="gi-t"><span className="med">{t(p.title)}</span><small>{t(p.note)}</small></span>
        <span className={cx('cb', p.on && 'on')} aria-hidden="true">{p.on && <Icon name="check" size="xs" />}</span>
      </button>
      <p className="onb-means"><Icon name="info" size="sm" />{t(p.means)}</p>
      {p.children}
    </div>
  );
}

function How({ s, set, found }: { s: Setup; set: (p: Partial<Setup>) => void; found: Found }) {
  const ready = (found.agents ?? []).filter((a) => a.status !== 'not_installed');
  return (
    <div className="onb-paths">
      <PathCard on={s.cli} icon="term" cat="k-sea" title="setup.cli" note="setup.cliNote" means="setup.cliMeans" onToggle={() => set({ cli: !s.cli, api: s.api, pathsChosen: true })}>
        {found.agents === null ? (
          <p className="xs t3 row gap-1"><span className="spin" />{t('setup.looking')}</p>
        ) : ready.length ? (
          <ul className="onb-found">
            {ready.map((a) => <li key={a.id} className="row gap-1"><span className="med">{a.name}</span>{a.version && <span className="mono xs t3">{a.version}</span>}<span className={cx('badge sq', a.status === 'ready' ? 'ok' : 'wait')}>{t(`agent.status.${a.status}`)}</span></li>)}
          </ul>
        ) : (
          <p className="xs t3">{t('setup.noneFound')}</p>
        )}
      </PathCard>
      <PathCard on={s.api} icon="key" cat="k-acc" title="setup.apiPath" note="setup.apiPathNote" means="setup.apiMeans" onToggle={() => set({ api: !s.api, cli: s.cli, pathsChosen: true })} />
    </div>
  );
}

type Busy = { id: string; what: 'install' | 'test' } | null;
type TestResult = { ok: boolean; ms: number; message: string };

/** One CLI agent: what it is, what it needs, and a test run. */
function AgentCard(p: { a: AgentInfo; on: boolean; onToggle: () => void; chosen: boolean; onChoose?: () => void; busy: Busy; test: TestResult | undefined; error: string | undefined; onInstall: () => void; onTest: () => void; onAgain: () => void }) {
  const { a } = p;
  const ready = a.status === 'ready';
  const notSignedIn = ready && (a.signed_in === false || (!!p.test && !p.test.ok && isSignInError(p.test.message)));
  const [noTerminal, setNoTerminal] = useState(false);
  const signIn = () => void startSignIn(a).catch(() => setNoTerminal(true));
  return (
    <div className={cx('onb-agent nest', ready && p.on && 'on', ready && 'clk')} onClick={onCard(ready ? p.onToggle : undefined)}>
      <div className="onb-agent-h">
        {ready ? (
          <button type="button" role="checkbox" aria-checked={p.on} className="onb-pick" onClick={p.onToggle} aria-label={t('setup.useAgent', { name: a.name })}>
            <span className={cx('cb', p.on && 'on')} aria-hidden="true">{p.on && <Icon name="check" size="xs" />}</span>
          </button>
        ) : (
          <span className="onb-pick"><span className="tool-ic k-clay"><Icon name="term" /></span></span>
        )}
        <span className="gi-t">
          <span className="row gap-1"><span className="med">{a.name}</span>{a.version && <span className="mono xs t3">{a.version}</span>}<span className={cx('badge sq', notSignedIn ? 'wait' : ready ? 'ok' : a.status === 'needs_adapter' ? 'wait' : '')}>{notSignedIn ? t('signin.needed') : t(`agent.status.${a.status}`)}</span></span>
          <small className="mono trunc">{a.executable ?? a.launch ?? ''}</small>
        </span>
        {ready && p.on && p.onChoose && (p.chosen
          ? <span className="badge run">{t('setup.mainAgent')}</span>
          : <button type="button" className="btn btn-ghost btn-sm" onClick={p.onChoose}>{t('setup.makeMain')}</button>)}
        {ready && a.signed_in == null && !notSignedIn && (a.can_sign_in || shell) && (
          <button type="button" className="btn btn-ghost btn-sm" onClick={signIn}>{t('signin.short')}</button>
        )}
        {ready && (
          <button type="button" className="btn btn-secondary btn-sm" disabled={!!p.busy} onClick={p.onTest}>
            {p.busy?.what === 'test' && p.busy.id === a.id ? <span className="spin" /> : <Icon name="arrow" size="sm" />}{t('setup.testRun')}
          </button>
        )}
      </div>
      {a.status !== 'ready' && a.install_command && (
        <div className="onb-agent-b">
          <p className="xs t2">{t(a.status === 'needs_adapter' ? 'setup.adapterNote' : 'setup.installNote')}</p>
          <div className="row gap-1"><code className="cmd path grow">{a.install_command}</code>
            <button type="button" className="btn btn-primary btn-sm" disabled={!!p.busy} onClick={p.onInstall}>{p.busy?.what === 'install' && p.busy.id === a.id && <span className="spin" />}{t('setup.install')}</button>
          </div>
        </div>
      )}
      {p.error && <p className="xs del onb-agent-b">{t('setup.installFailed', { message: p.error })}</p>}
      {noTerminal && <p className="xs del onb-agent-b">{t('signin.noTerminal')}</p>}
      {p.test && (
        <p className={cx('xs onb-agent-l', p.test.ok ? 'add' : 'del')}>
          <Icon name={p.test.ok ? 'check' : 'alert'} size="sm" />
          {p.test.ok ? t('setup.testOk', { time: fmtDuration(p.test.ms) }) : p.test.message}
        </p>
      )}
      {notSignedIn && (
        <div className="onb-agent-b onb-signin">
          <p className="xs t2">{t('signin.cardNote', { name: a.name })}</p>
          {!a.can_sign_in && !shell && a.login_hint && <p className="xs t3">{a.login_hint}</p>}
          <div className="row gap-1">
            {(a.can_sign_in || shell) && (
              <button type="button" className="btn btn-primary btn-sm" onClick={signIn}>{a.can_sign_in ? <Icon name="key" size="sm" /> : <Icon name="term" size="sm" />}{t(a.can_sign_in ? 'signin.button' : 'setup.openSignIn', { name: a.name })}</button>
            )}
            <button type="button" className="btn btn-ghost btn-sm" onClick={p.onAgain}><Icon name="refresh" size="sm" />{t('setup.checkAgain')}</button>
          </div>
        </div>
      )}
      {ready && <p className="xs t3 onb-agent-l"><Icon name="lock" size="sm" />{t('setup.agentPrompt', { name: a.name })}</p>}
    </div>
  );
}

/** The CLI agents found, their install, sign-in and test run, and the registry. Used by the first run and by Settings. */
export function AgentList({ chosen, onChoose, folder, agents: found, registry, reload }: { chosen: string | null; onChoose?: (id: string | null) => void; folder: string | null; agents: AgentInfo[] | null; registry: RegistryAgent[] | null; reload: () => void }) {
  const [busy, setBusy] = useState<Busy>(null);
  const [tests, setTests] = useState<Record<string, TestResult>>({});
  const [errors, setErrors] = useState<Record<string, string>>({});
  const [, redraw] = useState(0);
  const projects = useApp((st) => st.projects);
  const signedIn = useSignIn((st) => st.finished);
  useEffect(() => {
    if (signedIn) reload();
  }, [signedIn, reload]);
  const agents = found ?? [];
  const installedIds = new Set(agents.map((a) => a.id));
  const catalog = (registry ?? []).filter((r) => !r.installed && !installedIds.has(r.id));

  const install = async (id: string) => {
    setBusy({ id, what: 'install' });
    setErrors((e) => ({ ...e, [id]: '' }));
    try {
      await transport.request({ type: 'InstallAgent', agent_id: id });
      reload();
    } catch (error) {
      setErrors((e) => ({ ...e, [id]: error instanceof Error ? error.message : String(error) }));
    }
    setBusy(null);
  };

  /** A short real request through the agent, timed until its turn ends. */
  const test = async (a: AgentInfo) => {
    setBusy({ id: a.id, what: 'test' });
    const started = performance.now();
    try {
      const { session } = await transport.request({ type: 'CreateSession', project_path: folder ?? projects[0] ?? '.', agent_id: a.id });
      const id = session.info.id;
      const result = await new Promise<TestResult>((resolve) => {
        const stop = transport.subscribe((sid, e) => {
          if (sid !== id) return;
          if (e.type === 'TurnFinished' || e.type === 'Error') {
            stop();
            resolve(e.type === 'Error' ? { ok: false, ms: 0, message: e.message } : { ok: e.reason === 'finished', ms: Math.round(performance.now() - started), message: '' });
          }
        });
        void transport.request({ type: 'SendMessage', session_id: id, text: t('setup.testPrompt') }).catch((error) => {
          stop();
          resolve({ ok: false, ms: 0, message: String(error) });
        });
      });
      setTests((x) => ({ ...x, [a.id]: result }));
      if (result.ok && !chosen) onChoose?.(a.id);
    } catch (error) {
      setTests((x) => ({ ...x, [a.id]: { ok: false, ms: 0, message: error instanceof Error ? error.message : String(error) } }));
    }
    setBusy(null);
  };

  /** Several agents can be on; the main one runs the first session and stays one of them. */
  const toggle = (a: AgentInfo) => {
    const on = !agentOn(a.id);
    setAgentOn(a.id, on);
    redraw((n) => n + 1);
    if (!on && chosen === a.id) onChoose?.(usableAgents(agents)[0]?.id ?? null);
    if (on && !chosen) onChoose?.(a.id);
  };

  if (found === null) return <p className="row gap-1 t3"><span className="spin" />{t('setup.looking')}</p>;
  return (
    <div className="stack">
      {agents.length ? (
        agents.map((a) => (
          <AgentCard key={a.id} a={a} on={agentOn(a.id)} onToggle={() => toggle(a)} chosen={chosen === a.id} onChoose={onChoose && (() => onChoose(a.id))} busy={busy} test={tests[a.id]} error={errors[a.id] || undefined} onInstall={() => void install(a.id)} onTest={() => void test(a)} onAgain={reload} />
        ))
      ) : (
        <div className="empty nest"><span className="ic"><Icon name="term" /></span><b>{t('setup.noAgents')}</b><p>{t('setup.noAgentsText')}</p></div>
      )}
      {catalog.length > 0 && (
        <>
          <div className="subh"><span className="semi">{t('setup.catalog')}</span><span className="xs t3 trunc">{t('setup.catalogNote')}</span></div>
          <div className="glist nest">
            {catalog.map((r) => (
              <div key={r.id} className="gi">
                <span className="tool-ic k-sea"><Icon name="term" /></span>
                <span className="gi-t"><span className="trunc med">{r.name}</span><small className="trunc">{r.description}</small>{errors[r.id] && <small className="del">{t('setup.installFailed', { message: errors[r.id] })}</small>}</span>
                {r.install_command ? (
                  <button type="button" className="btn btn-secondary btn-sm" disabled={!!busy} title={r.install_command} onClick={() => void install(r.id)}>
                    {busy?.id === r.id && <span className="spin" />}{t('setup.install')}
                  </button>
                ) : (
                  <span className="xs t3">{t('setup.installByHand')}</span>
                )}
              </div>
            ))}
          </div>
        </>
      )}
    </div>
  );
}

type Check = { state: 'idle' } | { state: 'running' } | { state: 'done'; ok: boolean; message: string; ms: number };

const ERROR_TEXT: Record<string, { what: Key; fix: Key }> = {
  network: { what: 'setup.err.network', fix: 'setup.err.networkFix' },
  auth: { what: 'setup.err.auth', fix: 'setup.err.authFix' },
  balance: { what: 'setup.err.balance', fix: 'setup.err.balanceFix' },
  rate: { what: 'setup.err.rate', fix: 'setup.err.rateFix' },
  other: { what: 'setup.err.other', fix: 'setup.err.otherFix' },
};

/** Connects an API provider: preset, key, check, models and the default model. */
function Api({ s, set, found }: { s: Setup; set: (p: Partial<Setup>) => void; found: Found }) {
  const providers = useApp((st) => st.providers);
  const { loadProviders, loadModels } = useApp.getState();
  const [chosen, setChosen] = useState<ProviderPreset | null>(null);
  const preset = chosen ?? found.presets?.[0] ?? null;
  const [urlEdit, setUrlEdit] = useState<string | null>(null);
  const url = urlEdit ?? preset?.base_url ?? '';
  const setUrl = setUrlEdit;
  const [key, setKey] = useState('');
  const [reveal, setReveal] = useState(false);
  const [check, setCheck] = useState<Check>({ state: 'idle' });
  const [touched, setTouched] = useState(false);
  const run = useRef(0);
  const keyField = useRef<HTMLInputElement>(null);
  const providerId = s.providerId;
  const models = useApp((st) => (providerId ? st.models[providerId] : undefined));
  // Providers connected before this one, when the user adds a second.
  const connected = providers.filter((p) => p.role === 'chat' && p.id !== providerId && (p.has_api_key || p.kind === 'openai_compatible'));

  const urlError = /^https?:\/\/\S+$/.test(url) ? '' : t('provider.urlError');
  const connect = useCallback(async () => {
    if (!preset) return;
    const mine = ++run.current;
    setCheck({ state: 'running' });
    const started = performance.now();
    try {
      const existing = providers.find((p) => p.id === providerId);
      const { provider } = await transport.request({
        type: 'SaveProvider',
        provider: { id: existing?.id ?? null, name: preset.name, kind: preset.kind, base_url: url, api_key: key.trim() ? key.trim() : null, role: 'chat' },
      });
      if (mine !== run.current) return;
      set({ providerId: provider.id });
      const result = await transport.request({ type: 'TestProvider', provider_id: provider.id });
      if (result.ok) {
        const models = await loadModels(provider.id, true);
        const first = models.find((m) => m.supports_tools === true) ?? models.find((m) => m.supports_tools !== false);
        if (first && useApp.getState().defaultModel?.provider_id !== provider.id) useApp.getState().setDefaultModel(provider.id, first.id);
      }
      if (mine !== run.current) return;
      setCheck({ state: 'done', ok: result.ok, message: result.message, ms: Math.round(performance.now() - started) });
      void loadProviders();
    } catch (error) {
      if (mine === run.current) setCheck({ state: 'done', ok: false, message: error instanceof Error ? error.message : String(error), ms: 0 });
    }
  }, [preset, providers, providerId, url, key, set, loadModels, loadProviders]);

  // The check starts by itself after typing, a moment after the last key.
  const latest = useRef(connect);
  useEffect(() => {
    latest.current = connect;
  });
  const canTry = !!preset && !urlError && touched && (!preset.needs_api_key || key.trim().length > 8);
  useEffect(() => {
    if (!canTry) return;
    const timer = setTimeout(() => void latest.current(), 700);
    return () => clearTimeout(timer);
  }, [canTry, url, key]);

  const err = check.state === 'done' && !check.ok ? ERROR_TEXT[errorKind(check.message)] : null;
  const toolModels = (models ?? []).filter((m) => m.supports_tools !== false).length;

  const another = () => {
    set({ providerId: null });
    setKey('');
    setTouched(false);
    setCheck({ state: 'idle' });
  };

  return (
    <div className="stack onb-api">
      {connected.length > 0 && (
        <div className="row gap-1 wrap">{connected.map((p) => <span key={p.id} className="chip"><Icon name="check" />{p.name}</span>)}</div>
      )}
      <div className="field">
        <span className="label">{t('setup.provider')}</span>
        <div className="onb-presets" role="radiogroup" aria-label={t('setup.provider')}>
          {(found.presets ?? []).map((p) => (
            <button key={`${p.kind}-${p.name}`} type="button" role="radio" aria-checked={preset?.name === p.name} className={cx('onb-preset', preset?.name === p.name && 'on')} onClick={() => { setChosen(p); setUrlEdit(null); setTouched(true); }}>
              <span className="med">{p.name}</span>
              {p.note && <small className="trunc">{p.note}</small>}
            </button>
          ))}
        </div>
      </div>
      {preset && !preset.base_url && (
        <label className="field">
          <span className="label">{t('provider.url')}</span>
          <input className={cx('input mono', urlError && 'is-error')} value={url} spellCheck={false} placeholder={t('setup.urlHint')} onChange={(e) => { setUrl(e.target.value); setTouched(true); }} />
          {urlError && <span className="hint err">{urlError}</span>}
        </label>
      )}
      {preset?.needs_api_key && (
        <div className="field">
          <div className="row gap-1"><label className="label grow" htmlFor="setup-key">{t('provider.key')}</label>
            {preset.key_url && (shell ? <button type="button" className="btn btn-ghost btn-sm" onClick={() => void shell!.openUrl(preset.key_url!)}><Icon name="ext" size="sm" />{t('setup.getKey')}</button> : <a className="btn btn-ghost btn-sm" href={preset.key_url} target="_blank" rel="noreferrer"><Icon name="ext" size="sm" />{t('setup.getKey')}</a>)}
          </div>
          <span className="in-wrap">
            <Icon name="key" size="sm" />
            <input ref={keyField} id="setup-key" className="input mono has-trail" type={reveal ? 'text' : 'password'} autoComplete="off" spellCheck={false} value={key} placeholder={t('welcome.keyPaste')} onChange={(e) => { setKey(e.target.value); setTouched(true); }} />
            <span className="trail"><IconButton small label={reveal ? t('provider.keyHide') : t('provider.keyShow')} icon="eye" pressed={reveal} onClick={() => setReveal(!reveal)} /></span>
          </span>
          <span className="hint row"><Icon name="lock" size="sm" />{t('welcome.keyHint')}</span>
        </div>
      )}
      {preset?.kind === 'venice' && (
        <div className="alert nest acc"><Icon name="eye" /><div className="grow"><b>{t('setup.veniceOff')}</b><p className="xs">{t('setup.veniceOffNote')}</p></div></div>
      )}
      <div className="row gap-2">
        {check.state === 'running' && <span className="badge run"><span className="spin" />{t('welcome.checking')}</span>}
        {check.state === 'done' && check.ok && <span className="badge ok"><Icon name="check" />{t('welcome.connected', { time: fmtDuration(check.ms) })}</span>}
        <span className="grow" />
        {!(check.state === 'done' && check.ok) && <button type="button" className="btn btn-secondary btn-sm" disabled={!preset || !!urlError || check.state === 'running'} onClick={() => void connect()}><Icon name="refresh" size="sm" />{t('models.check')}</button>}
      </div>
      {err && (
        <div className="alert nest bad" role="alert">
          <Icon name="alert" />
          <div className="grow"><b>{t(err.what)}</b><p className="xs">{t(err.fix)}</p><pre className="xs">{check.state === 'done' ? check.message : ''}</pre>
            <div className="row gap-1">
              {errorKind(check.state === 'done' ? check.message : '') === 'auth' ? <button type="button" className="btn btn-secondary btn-sm" onClick={() => keyField.current?.focus()}>{t('setup.err.pasteKey')}</button> : <button type="button" className="btn btn-secondary btn-sm" onClick={() => void connect()}>{t('error.retry')}</button>}
            </div>
          </div>
        </div>
      )}
      {providerId && models && (
        <>
          {models.length > 0 && toolModels === 0 && (
            <div className="alert nest warn"><Icon name="alert" /><div className="grow"><b>{t('setup.noToolModels')}</b><p className="xs">{t('setup.noToolModelsNote')}</p></div></div>
          )}
          <div className="subh"><span className="semi">{t('provider.models')}</span><span className="xs t3 trunc">{t('welcome.modelsNote')}</span></div>
          <ModelPicker providerId={providerId} loading={check.state === 'running'} onCheck={() => void connect()} />
          {check.state === 'done' && check.ok && <div><button type="button" className="btn btn-ghost btn-sm" onClick={another}><Icon name="plus" size="sm" />{t('setup.anotherProvider')}</button></div>}
        </>
      )}
      {!preset && found.presets === null && <p className="row gap-1 t3"><span className="spin" />{t('setup.looking')}</p>}
    </div>
  );
}

export const MODES: { id: PermissionMode; label: Key; asks: Key; free: Key }[] = [
  { id: 'ask', label: 'mode.ask', asks: 'setup.mode.ask.asks', free: 'setup.mode.ask.free' },
  { id: 'auto', label: 'mode.auto', asks: 'setup.mode.auto.asks', free: 'setup.mode.auto.free' },
  { id: 'accept_edits', label: 'mode.acceptEdits', asks: 'setup.mode.edits.asks', free: 'setup.mode.edits.free' },
  { id: 'plan', label: 'mode.plan', asks: 'setup.mode.plan.asks', free: 'setup.mode.plan.free' },
  { id: 'full_access', label: 'mode.full', asks: 'setup.mode.full.asks', free: 'setup.mode.full.free' },
];

/** The permission mode new sessions start in, each with what it asks about and what it does freely. */
export function ModeList() {
  const defaultMode = useApp((st) => st.defaultMode);
  const { setDefaultMode } = useApp.getState();
  return (
    <div className="glist nest" role="radiogroup" aria-label={t('setup.permissions')}>
      {MODES.map((m) => (
        <button key={m.id} type="button" role="radio" aria-checked={defaultMode === m.id} className="gi onb-mode" onClick={() => setDefaultMode(m.id)}>
          <span className={cx('cb radio', defaultMode === m.id && 'on')} aria-hidden="true" />
          <span className="gi-t">
            <span className="row gap-1"><span className="med">{t(m.label)}</span>{m.id === 'ask' && <span className="badge sq ok">{t('setup.recommended')}</span>}</span>
            <small>{t('setup.asks', { what: t(m.asks) })}</small>
            <small>{t('setup.free', { what: t(m.free) })}</small>
          </span>
        </button>
      ))}
    </div>
  );
}

function Defaults({ s, found }: { s: Setup; found: Found }) {
  const defaultModel = useApp((st) => st.defaultModel);
  const update = useUpdates((st) => st.view);
  const [closeToTray, setCloseToTray] = useState<boolean | null>(null);
  useEffect(() => {
    void shell?.settings().then((x) => setCloseToTray(x.close_to_tray));
  }, []);
  const agent = (found.agents ?? []).find((a) => a.id === s.agentId);
  return (
    <div className="stack">
      <div className="caps glist-h first">{t('setup.newSessions')}</div>
      <div className="glist nest">
        <div className="gi">
          <span className="tool-ic k-acc"><Icon name="cpu" /></span>
          <span className="gi-t"><span className="med">{t('setup.runsOn')}</span><small>{s.api && defaultModel ? t('setup.runsOnHenia', { model: defaultModel.model }) : agent ? t('setup.runsOnAgent', { name: agent.name }) : t('setup.runsOnNone')}</small></span>
        </div>
        <div className="gi">
          <span className="tool-ic k-plum"><Icon name="layers" /></span>
          <span className="gi-t"><span className="med">{t('setup.children')}</span><small>{t('setup.childrenNote')}</small></span>
        </div>
      </div>
      <div className="caps glist-h">{t('setup.permissions')}</div>
      <ModeList />
      {(closeToTray !== null || update) && (
        <>
          <div className="caps glist-h">{t('setup.app')}</div>
          <div className="glist nest">
            {closeToTray !== null && (
              <Toggle icon="x" cat="k-sea" label={t('general.closeToTray')} note={t('general.closeWindowNote')} on={closeToTray} onChange={(on) => { setCloseToTray(on); void shell!.settings().then((x) => shell!.setSettings({ ...x, close_to_tray: on })); }} />
            )}
            {update && <Toggle icon="refresh" cat="k-moss" label={t('update.auto')} note={t('update.autoNote')} on={update.auto} onChange={(auto) => useUpdates.getState().setSettings(update.channel, auto)} />}
          </div>
        </>
      )}
    </div>
  );
}

const KIND_TITLE: Record<InventoryItem['kind'], Key> = { mcp_servers: 'setup.import.mcp', skills: 'setup.import.skills', instructions: 'setup.import.instructions' };
const choiceKey = (c: ImportChoice) => `${c.source}|${c.kind}|${c.path}|${c.name}`;

/** What was found to bring over, with sources, masked secrets and the result of each. */
export function Import({ items, notes, onDone, onOpenConnectors }: { items: InventoryItem[]; notes: string[]; onDone: (results: ImportResult[]) => void; onOpenConnectors?: () => void }) {
  const all = useMemo(() => items.flatMap((it) => it.entries.map((e) => ({ item: it, entry: e, choice: { source: it.source, kind: it.kind, path: it.path, name: e.name } }))), [items]);
  const [picked, setPicked] = useState(() => new Set(all.map((x) => choiceKey(x.choice))));
  const [secrets, setSecrets] = useState(true);
  const [results, setResults] = useState<ImportResult[] | null>(null);
  const [busy, setBusy] = useState(false);
  const fail = useApp((st) => st.fail);
  const run = async () => {
    setBusy(true);
    try {
      const r = await transport.request({ type: 'ApplyImport', choices: all.filter((x) => picked.has(choiceKey(x.choice))).map((x) => x.choice), with_secrets: secrets });
      setResults(r.results);
      onDone(r.results);
    } catch (error) {
      fail(error);
    }
    setBusy(false);
  };
  const outcome = (c: ImportChoice) => results?.find((r) => choiceKey(r.choice) === choiceKey(c));
  return (
    <div className="stack">
      {(['mcp_servers', 'skills', 'instructions'] as const).map((kind) => {
        const rows = all.filter((x) => x.item.kind === kind);
        if (!rows.length) return null;
        return (
          <Fold key={kind} title={t(KIND_TITLE[kind])} count={rows.length} picked={rows.filter((x) => picked.has(choiceKey(x.choice))).length}>
            <div className="glist nest">
              {rows.map(({ item, entry, choice }) => {
                const k = choiceKey(choice);
                const done = outcome(choice);
                return (
                  <label key={k} className="gi onb-imp">
                    <input type="checkbox" className="cb-native" checked={picked.has(k)} disabled={!!results} onChange={() => setPicked((p) => { const n = new Set(p); if (n.has(k)) n.delete(k); else n.add(k); return n; })} />
                    <span className="gi-t">
                      <span className="row gap-1"><span className="med trunc">{entry.name}</span><span className="badge sq">{t('setup.import.from', { source: item.source })}</span></span>
                      {entry.detail && <small className={cx('trunc', kind === 'mcp_servers' && 'mono')}>{entry.detail}</small>}
                      {entry.secret_names.length > 0 && <span className="row gap-1 wrap">{entry.secret_names.map((n) => <span key={n} className="chip mono">{n} ••••</span>)}</span>}
                      {entry.note && <small className="warnc">{entry.note}</small>}
                      {done && <small className={done.outcome === 'imported' ? 'add' : done.outcome === 'failed' ? 'del' : 't3'}>{t(`setup.import.${done.outcome}`)}{done.detail && `: ${done.detail}`}</small>}
                      {done && kind === 'mcp_servers' && done.outcome === 'imported' && <span className={cx('badge sq', /sign in/i.test(done.detail ?? '') ? 'wait' : /secret|value/i.test(done.detail ?? '') ? '' : 'ok')}>{t(/sign in/i.test(done.detail ?? '') ? 'setup.import.stateLogin' : /secret|value/i.test(done.detail ?? '') ? 'setup.import.stateSecrets' : 'setup.import.stateReady')}</span>}
                    </span>
                  </label>
                );
              })}
            </div>
          </Fold>
        );
      })}
      <div className="glist nest"><Toggle icon="key" cat="k-acc" label={t('setup.import.secrets')} note={t('setup.import.secretsNote')} on={secrets} onChange={setSecrets} /></div>
      {(notes.length ? notes : [t('setup.import.notCarried')]).map((n) => <p key={n} className="xs t3 row gap-1 onb-note"><Icon name="info" size="sm" />{n}</p>)}
      {!results && <div><button type="button" className="btn btn-secondary" disabled={busy || !picked.size} onClick={() => void run()}>{busy && <span className="spin" />}{t('setup.import.run', { count: picked.size })}</button></div>}
      {results && onOpenConnectors && results.some((r) => r.choice.kind === 'mcp_servers' && r.outcome === 'imported') && <div><button type="button" className="btn btn-secondary" onClick={onOpenConnectors}><Icon name="plug" size="sm" />{t('setup.import.openConnectors')}</button></div>}
    </div>
  );
}

function Project({ s, set }: { s: Setup; set: (p: Partial<Setup>) => void }) {
  const [busy, setBusy] = useState(false);
  const sample = async () => {
    setBusy(true);
    const path = shell ? await shell.sampleProject().catch(() => null) : 'C:\\Users\\you\\AppData\\Local\\Temp\\henia-sample';
    setBusy(false);
    if (path) set({ folder: path, sample: true });
  };
  return (
    <div className="stack onb-project">
      <div className="onb-paths">
        <button type="button" className={cx('onb-path nest onb-path-h', s.folder && !s.sample && 'on')} onClick={() => void pickFolder(t('folder.choose')).then((p) => p && set({ folder: p, sample: false }))}>
          <span className="tool-ic k-sky"><Icon name="folder" /></span>
          <span className="gi-t"><span className="med">{t('setup.ownFolder')}</span><small>{s.folder && !s.sample ? s.folder : t('setup.ownFolderNote')}</small></span>
        </button>
        <button type="button" className={cx('onb-path nest onb-path-h', s.sample && 'on')} disabled={busy} onClick={() => void sample()}>
          <span className="tool-ic k-moss">{busy ? <span className="spin" /> : <Icon name="layers" />}</span>
          <span className="gi-t"><span className="med">{t('setup.sample')}</span><small>{s.sample && s.folder ? s.folder : t('setup.sampleNote')}</small></span>
        </button>
      </div>
      <p className="xs t3 row gap-1"><Icon name="shield" size="sm" />{t('setup.trust')}</p>
    </div>
  );
}

const TIPS: { id: string; icon: string; title: Key; text: Key }[] = [
  { id: 'queue', icon: 'queue', title: 'setup.tip.queue', text: 'setup.tip.queueText' },
  { id: 'tray', icon: 'panel-r', title: 'setup.tip.tray', text: 'setup.tip.trayText' },
  { id: 'children', icon: 'layers', title: 'setup.tip.children', text: 'setup.tip.childrenText' },
];

function Done({ s, found, text, setText }: { s: Setup; found: Found; text: string; setText: (v: string) => void }) {
  const defaultModel = useApp((st) => st.defaultModel);
  const defaultMode = useApp((st) => st.defaultMode);
  const providers = useApp((st) => st.providers);
  const [closed, setClosed] = useState<string[]>([]);
  const agent = (found.agents ?? []).find((a) => a.id === s.agentId);
  const prompts: Key[] = s.sample ? ['setup.try.sample1', 'setup.try.sample2', 'setup.try.sample3'] : ['setup.try.own1', 'setup.try.own2', 'setup.try.own3'];
  const engines = [s.cli && agent?.name, s.api && providers.find((p) => p.id === s.providerId)?.name].filter(Boolean).join(', ');
  return (
    <div className="stack">
      <dl className="onb-summary">
        <dt>{t('setup.sum.engines')}</dt><dd>{engines || t('setup.runsOnNone')}</dd>
        <dt>{t('setup.sum.model')}</dt><dd className={cx(s.api && defaultModel && 'mono')}>{s.api && defaultModel ? defaultModel.model : agent ? t('setup.runsOnAgent', { name: agent.name }) : t('setup.runsOnNone')}</dd>
        <dt>{t('setup.sum.mode')}</dt><dd>{t(MODES.find((m) => m.id === defaultMode)?.label ?? 'mode.ask')}</dd>
        <dt>{t('setup.sum.project')}</dt><dd className="mono trunc">{s.folder ? projectName(s.folder) : ''}</dd>
      </dl>
      <div className="comp nest onb-comp">
        <textarea rows={2} value={text} aria-label={t('composer.message')} placeholder={t('composer.placeholder')} onChange={(e) => setText(e.target.value)} />
        <div className="row gap-1 wrap onb-tries">{prompts.map((p) => <button key={p} type="button" className="chip onb-try" onClick={() => setText(t(p))}>{t(p)}</button>)}</div>
      </div>
      <div className="onb-tips">
        {TIPS.filter((tip) => !closed.includes(tip.id)).map((tip) => (
          <div key={tip.id} className="alert nest">
            <Icon name={tip.icon} />
            <div className="grow"><b>{t(tip.title)}</b><p className="xs">{t(tip.text)}</p></div>
            <IconButton small label={t('common.close')} icon="x" onClick={() => setClosed([...closed, tip.id])} />
          </div>
        ))}
      </div>
    </div>
  );
}

// ---------- The wizard ----------

const startTime = () => Date.now();
/** Whole seconds since the setup began. */
const secondsSince = (from: number | null) => (from === null ? 0 : Math.max(0, Math.round((Date.now() - from) / 1000)));

/** First run: from a fresh install to the first turn, every step undoable, nothing forced but an engine and a folder. */
export function Onboarding() {
  const [saved, setS] = useState<Setup>(() => readSetup() ?? FRESH);
  const { found, reload } = useDiscovery();
  const defaultModel = useApp((st) => st.defaultModel);
  const { newSession, send, addProject, setView } = useApp.getState();
  const [text, setText] = useState('');
  const [starting, setStarting] = useState(false);
  /** Turned-on agents that are not signed in, asked about once when leaving their step. */
  const [unsigned, setUnsigned] = useState<AgentInfo[] | null>(null);
  const [imported, setImported] = useState(false);
  // Until the user picks, the paths follow what was found: a CLI agent first when there is one.
  const agentFound = (found.agents ?? []).some((a) => a.status === 'ready');
  const paths: Setup = saved.pathsChosen || found.agents === null ? saved : { ...saved, cli: agentFound, api: !agentFound };
  const s: Setup = paths.agentId || !paths.cli ? paths : { ...paths, agentId: usableAgents(found.agents ?? [])[0]?.id ?? null };

  const set = useCallback((p: Partial<Setup>) => setS((prev) => {
    const next = { ...prev, ...p };
    writeSetup(next);
    return next;
  }), []);


  // The answer about usage data comes from the core; until it is known no step after it shows.
  const privacy = usePrivacy((st) => st.status);
  const privacyError = usePrivacy((st) => st.error);
  const memory = useMemory((st) => st.status);
  useEffect(() => {
    void usePrivacy.getState().load();
    void useMemory.getState().load();
  }, []);
  const consentKnown = privacy !== null || privacyError !== null;
  // A core that cannot keep the answer sends nothing either: the setup then goes on.
  const decided = privacyError !== null || (privacy !== null && privacy.consent !== 'unset');

  const canImport = (found.inventory ?? []).some((it) => it.entries.length > 0);
  const steps = stepsFor(s, canImport);
  const step = reachable(steps, s.step, decided);
  const at = steps.indexOf(step);
  useEffect(() => {
    if (consentKnown) track('onboarding_step', { step: STEP_NAME[step], action: 'shown' });
  }, [step, consentKnown]);
  const go = (to: StepId, action: 'next' | 'back' | 'skip') => {
    track('onboarding_step', { step: STEP_NAME[step], action });
    set(saved.startedAt === null ? { step: to, startedAt: startTime() } : { step: to });
    document.querySelector('.onb-body')?.scrollTo({ top: 0 });
  };
  const next = (action: 'next' | 'skip' = 'next') => go(steps[Math.min(at + 1, steps.length - 1)], action);
  const back = () => at > 0 && go(steps[at - 1], 'back');
  const chooseConsent = async (on: boolean) => {
    await answer(on);
    next();
  };

  const agentReady = !!s.agentId && usableAgents(found.agents ?? []).some((a) => a.id === s.agentId);
  const apiReady = !!s.providerId && defaultModel?.provider_id === s.providerId;
  const engineReady = agentReady || apiReady;
  const optional: Partial<Record<StepId, boolean>> = { agents: s.api, api: s.cli, defaults: true, memory: true, import: true };
  const ready: Record<StepId, boolean> = {
    welcome: true,
    privacy: decided,
    how: s.cli || s.api,
    agents: agentReady,
    api: apiReady,
    defaults: true,
    memory: memory?.state === 'connected',
    import: imported,
    project: !!s.folder,
    done: engineReady && !!s.folder,
  };

  const start = async () => {
    if (!s.folder) return;
    setStarting(true);
    addProject(s.folder);
    const id = await newSession(s.folder, !apiReady && agentReady ? (s.agentId ?? undefined) : undefined);
    track('onboarding_done', {
      seconds: secondsSince(s.startedAt),
      path_cli: s.cli,
      path_api: s.api,
      imported_mcp: s.importedMcp,
      imported_skills: s.importedSkills,
      memory: memory?.state === 'connected',
    });
    if (id && text.trim()) send(text.trim());
    set({ done: true });
    setStarting(false);
    if (id) setView('session');
  };

  // Every agent that is on should be signed in: a session on one that is not fails at once.
  const leaveAgents = () => {
    const missing = usableAgents(found.agents ?? []).filter((a) => a.signed_in === false);
    if (missing.length) setUnsigned(missing);
    else next();
  };

  const footer = footerFor(step, { ready: ready[step], optional: !!optional[step], imported, coreKeepsAnswer: !privacyError });
  const p: { label: Key; run: () => void; disabled: boolean } | null = footer.primary && {
    label: footer.primary.label,
    run: step === 'done' ? () => void start() : step === 'agents' ? () => leaveAgents() : () => next(),
    disabled: !footer.primary.enabled || starting,
  };

  // Enter takes the main action when no field or button has the focus; Alt+Left goes back.
  const onKey = (e: React.KeyboardEvent) => {
    const tag = (e.target as HTMLElement).tagName;
    if (e.key === 'Enter' && p && !['INPUT', 'TEXTAREA', 'BUTTON', 'SELECT', 'A'].includes(tag) && !p.disabled) {
      e.preventDefault();
      p.run();
    }
    if (e.key === 'ArrowLeft' && e.altKey) {
      e.preventDefault();
      back();
    }
  };

  const info = TITLES[step];
  const missing = step === 'done' && !engineReady ? t('setup.needEngine') : step === 'done' && !s.folder ? t('setup.needFolder') : '';

  return (
    <div className="onb split" onKeyDown={onKey}>
      <aside className="split-n island nest welcome-side onb-side">
        <div className="welcome-h">
          <span className="welcome-mark"><Mark /></span>
          <h4>{t('welcome.title')}</h4>
        </div>
        <ol className="wsteps" aria-label={t('welcome.steps')}>
          {steps.map((id, i) => (
            <li key={id} className={cx('wstep', i < at ? 'done' : i === at ? 'now' : 'todo')} aria-current={i === at ? 'step' : undefined}>
              <span className="wnum">{i < at ? <Icon name="check" size="xs" /> : i + 1}</span>
              <span className="grow"><span className="med trunc">{t(TITLES[id].title)}</span>{optional[id] && <small>{t('setup.optional')}</small>}</span>
            </li>
          ))}
        </ol>
      </aside>

      <div className="stackg set-page">
        <div className="scr-h island nest">
          <div className="grow trunc-box"><h4 className="trunc">{t(info.title)}</h4><p className="trunc">{t(info.note)}</p></div>
          <span className="xs t3 num onb-step">{t('setup.stepOf', { step: at + 1, count: steps.length })}</span>
        </div>
        <div className={cx('scr-b island nest inset scroll welcome-b onb-body', (step === 'welcome' || step === 'how' || step === 'privacy' || step === 'project') && 'center')}>
          {!consentKnown && <p className="row gap-1 t3"><span className="spin" />{t('setup.looking')}</p>}
          {consentKnown && step === 'welcome' && <Welcome />}
          {consentKnown && step === 'privacy' && <>{privacyError && <div className="alert nest warn"><Icon name="alert" /><div className="grow"><b>{t('privacy.unavailable', { message: privacyError })}</b></div></div>}<Consent onChoose={chooseConsent} /></>}
          {consentKnown && step === 'how' && <How s={s} set={set} found={found} />}
          {step === 'agents' && <AgentList chosen={s.agentId} onChoose={(agentId) => set({ agentId })} folder={s.folder} agents={found.agents} registry={found.registry} reload={reload} />}
          {step === 'api' && <Api s={s} set={set} found={found} />}
          {step === 'defaults' && <Defaults s={s} found={found} />}
          {step === 'memory' && <MemoryCard />}
          {step === 'import' && <Import items={found.inventory ?? []} notes={found.notes} onDone={(results) => {
            setImported(true);
            const count = (kind: string) => results.filter((r) => r.choice.kind === kind && r.outcome === 'imported').length;
            set({ importedMcp: count('mcp_servers'), importedSkills: count('skills') });
          }} />}
          {step === 'project' && <Project s={s} set={set} />}
          {step === 'done' && <Done s={s} found={found} text={text} setText={setText} />}

          <div className="welcome-f onb-f">
            {at > 0 && <button type="button" className="btn btn-ghost" onClick={back}><Icon name="left" size="sm" />{t('setup.back')}</button>}
            <span className="xs t3 grow trunc">{missing}</span>
            {footer.skip && <button type="button" className="btn btn-ghost" onClick={() => next('skip')}>{t('setup.skip')}</button>}
            {p && (
              <button type="button" className={cx('btn btn-primary btn-lg', starting && 'is-loading')} disabled={p.disabled} onClick={p.run}>
                {starting ? <span className="spin" /> : <Icon name="arrow" />}{t(p.label)}
              </button>
            )}
          </div>
        </div>
      </div>
      {unsigned && (
        <Modal
          title={t('signin.gateTitle')}
          onClose={() => setUnsigned(null)}
          footer={<button type="button" className="btn btn-ghost" onClick={() => { setUnsigned(null); next(); }}>{t('signin.gateContinue')}</button>}
        >
          <p>{t('signin.gateNote', { names: unsigned.map((a) => a.name).join(', ') })}</p>
          <div className="stack onb-gate">
            {unsigned.map((a) => (
              <button key={a.id} type="button" className="btn btn-primary" onClick={() => { setUnsigned(null); void startSignIn(a).catch(() => undefined); }}>
                <Icon name={a.can_sign_in ? 'key' : 'term'} size="sm" />{t(a.can_sign_in ? 'signin.button' : 'setup.openSignIn', { name: a.name })}
              </button>
            ))}
          </div>
        </Modal>
      )}
    </div>
  );
}
