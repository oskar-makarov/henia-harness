import { useEffect, useRef, useState } from 'react';
import type { Space } from '@protocol/Space';
import type { SpaceRuntimeUpdate } from '@protocol/SpaceRuntimeUpdate';
import { transport, remoteClient } from '../transport';
import { useSpaces } from '../state/spaces';
import { useApp } from '../state/store';
import { t } from '../i18n';
import { Icon, IconButton, Menu, Modal } from './ui';
import './spaces.css';
import { spaceClient } from '../lib/spaceClient';
import { workspaceUrl } from '../lib/spaceUrl';
import { asks, attention } from '../lib/attention';
import { useAttention } from '../state/attention';
import { reconnectSpace } from './SpaceRuntime';
import { SSH, SshDialog, SshNew } from './SshServer';

function UrlField({ label, value, onChange }: { label: string; value: string; onChange(value: string): void }) {
  const scheme = value.startsWith('http://') ? 'http://' : 'https://';
  return <label className="field">{label}<span className="space-url input"><span className="t3">{scheme}</span><input aria-label={label} inputMode="url" autoCapitalize="none" autoCorrect="off" spellCheck={false} value={value.replace(/^https?:\/\//i, '')} placeholder="work.example.com" onChange={(e) => onChange(workspaceUrl(e.target.value, scheme))} /></span></label>;
}


export function SpaceSwitcher() {
  const profiles = useSpaces((s) => s.profiles);
  const active = useSpaces((s) => s.activeId);
  const waiting = useAttention((s) => s.spaces);
  const summaries = useApp((s) => s.summaries);
  useEffect(() => { if (!spaceClient) void useSpaces.getState().init(); }, []);
  if (spaceClient) return null;
  // Answers wanted in each place; a mark on the button for those out of sight.
  const count = (id: string | null) => (id ? waiting[id] ?? [] : profiles.length ? attention(summaries) : []).filter(asks).length;
  const elsewhere = [null, ...profiles.map((p) => p.id)].some((id) => id !== active && count(id) > 0);
  return <div className="space-switch row">
    <Icon name={active ? 'globe' : 'monitor'} size="sm" />
    <div className="space-select grow">
      <Menu trigger={(p) => <button type="button" className={`input space-choice ${elsewhere ? 'asks' : ''}`} aria-label={elsewhere ? `${t('space.title')}. ${t('sessions.group.needs')}` : t('space.title')} {...p}><span className="trunc">{profiles.find((s) => s.id === active)?.name ?? t('space.local')}</span><Icon name="down" size="sm" className="space-select-arrow" /></button>}>
        {(close) => <>{[{ id: null, name: t('space.local') }, ...profiles].map((s) => <button key={s.id ?? 'local'} type="button" role="menuitemradio" aria-checked={active === s.id} className={`mi ${active === s.id ? 'is-sel' : ''}`} onClick={() => { close(); if (active !== s.id) useSpaces.getState().select(s.id); }}><Icon name={s.id ? 'globe' : 'monitor'} size="sm" /><span className="grow trunc">{s.name}</span>{count(s.id) > 0 && <span className="attn-n num" aria-label={t('attention.asking', { count: count(s.id) })}>{count(s.id)}</span>}{active === s.id && <Icon name="check" size="sm" />}</button>)}</>}
      </Menu>
    </div>
    {!remoteClient && <IconButton small icon="plus" label={t("space.add")} onClick={() => useSpaces.setState({ creating: true })} />}
    {!remoteClient && active && <IconButton small icon="sliders" label={t("space.connection")} onClick={() => useSpaces.setState({ dialogId: active })} />}
  </div>;
}

export function SpaceSetup({ space }: { space: Space }) {
  return <main className="space-setup island nest"><div className="empty nest">
    <span className="ic"><Icon name="globe" /></span><h3>{space.name}</h3>
    <p>{t(remoteClient ? 'phone.workspaceSetup' : 'space.setupRequired')}</p>
    {!remoteClient && <button className="btn btn-primary" onClick={() => useSpaces.setState({ dialogId: space.id })}>{t('space.finishSetup')}</button>}
  </div></main>;
}
function ConnectionBrowser({ space }: { space: Space }) {
  const frame = useSpaces((s) => s.frames[space.id]);
  const box = useRef<HTMLDivElement>(null);
  const image = useRef<HTMLImageElement>(null);
  const [size, setSize] = useState({ width: 800, height: 500 });
  const fail = useApp((s) => s.fail);
  const send = (input: import('@protocol/BrowserInput').BrowserInput) => { void transport.request({ type: 'SpaceInput', space_id: space.id, input }).catch(fail); };
  useEffect(() => {
    if (!box.current) return;
    const ro = new ResizeObserver(([e]) => setSize({ width: e.contentRect.width, height: e.contentRect.height }));
    ro.observe(box.current); return () => ro.disconnect();
  }, []);
  useEffect(() => { void transport.request({ type: 'OpenSpace', space_id: space.id }).then(() => transport.request({ type: 'SetSpaceViewport', space_id: space.id, width: 1280, height: 800 })).catch(fail); }, [space.id, fail]);
  const ratio = frame ? frame.width / frame.height : 1.6;
  const width = Math.max(1, Math.min(size.width, size.height * ratio));
  const at = (e: { clientX: number; clientY: number }) => { const r = image.current!.getBoundingClientRect(); return { x: (e.clientX - r.left) * frame.width / r.width, y: (e.clientY - r.top) * frame.height / r.height }; };
  return <div className="space-browser" ref={box} tabIndex={0} onCompositionEnd={(e) => { if (e.data) send({ type: 'text', text: e.data }); }} onPaste={(e) => { const text = e.clipboardData.getData('text'); if (text) { e.preventDefault(); send({ type: 'text', text }); } }} onKeyDown={(e) => { if (e.ctrlKey || e.metaKey || e.altKey || e.nativeEvent.isComposing) return; if (e.key.length === 1) { e.preventDefault(); send({ type: 'text', text: e.key }); } else if (['Enter', 'Backspace', 'Tab', 'Delete', 'ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown', 'Home', 'End', 'PageUp', 'PageDown'].includes(e.key)) { e.preventDefault(); send({ type: 'key', key: e.key }); } }}>
    {frame ? <img ref={image} style={{ width, height: width / ratio }} src={frame.url} alt={t("space.signInPage")} draggable={false} onClick={(e) => { box.current?.focus(); send({ type: 'click', ...at(e) }); }} onWheel={(e) => send({ type: 'scroll', ...at(e), delta_y: e.deltaY })} /> : <span className="spin" />}
  </div>;
}

function SpaceRules({ space }: { space: Space }) {
  const [policy, setPolicy] = useState({ ...space.policy, production_branch: space.policy.production_branch ?? '', demo_branch: space.policy.demo_branch ?? '' });
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  return <details><summary>{t('space.policy')}</summary><div className="stack">
    <label>{t('space.productionBranch')}<input className="input" value={policy.production_branch} onChange={(e) => setPolicy({ ...policy, production_branch: e.target.value })} /></label>
    <label>{t('space.demoBranch')}<input className="input" value={policy.demo_branch} onChange={(e) => setPolicy({ ...policy, demo_branch: e.target.value })} /></label>
    <label>{t('space.policyNotes')}<textarea className="input" value={policy.notes} onChange={(e) => setPolicy({ ...policy, notes: e.target.value })} /></label>
    {error && <p role="alert">{error}</p>}
    <button className="btn btn-secondary" disabled={busy || (space.adapter !== SSH && (!policy.production_branch.trim() || !policy.demo_branch.trim()))} onClick={() => {
      setBusy(true); setError('');
      void transport.request({ type: 'SaveSpace', space: { ...space, policy } }).then(({ space: saved }) => useSpaces.getState().replace({ ...saved, connected: space.connected })).catch((e) => setError(String(e))).finally(() => setBusy(false));
    }}>{t('space.save')}</button>
  </div></details>;
}

/** The server's codes say little; a busy port passes on its own within a minute. */
const connectError = (e: unknown) => (String(e).includes('LISTENER_AMBIGUOUS') ? t('space.portBusy') : e instanceof Error ? e.message : String(e));

/** Stopping the running module interrupts the space, so it takes a second, explicit press. */
function RestartModule({ space }: { space: Space }) {
  const [asking, setAsking] = useState(false);
  const [restarting, setRestarting] = useState(false);
  const [failed, setFailed] = useState('');
  const restart = () => {
    setRestarting(true); setFailed('');
    void transport.request({ type: 'ConnectSpaceRuntime', space_id: space.id, url: '', token: '', restart: true }).then(({ space: saved }) => {
      useSpaces.getState().replace(saved); reconnectSpace(space.id); void useSpaces.getState().checkRuntimeUpdate(space.id);
    }).catch((e) => setFailed(connectError(e))).finally(() => { setRestarting(false); setAsking(false); });
  };
  return <>
    {asking ? <>
      <p className="xs" role="alert">{t('space.moduleRestartWarn')}</p>
      <button type="button" className="btn btn-primary" disabled={restarting} onClick={restart}>{restarting ? t('space.autoConnecting') : t('space.moduleRestartYes')}</button>
      <button type="button" className="btn btn-ghost" disabled={restarting} onClick={() => setAsking(false)}>{t('common.cancel')}</button>
    </> : <button type="button" className="btn btn-primary" disabled={!space.connected} onClick={() => setAsking(true)}>{t('space.moduleRestart')}</button>}
    {failed && <p role="alert" className="xs">{failed}</p>}
  </>;
}

type StatusKind = 'sign-in' | 'connect' | 'connecting' | 'updating' | 'waiting' | 'failed' | 'ready';

/** The one thing the connection of a space is at, so the dialog can ask for one thing. */
export function spaceStatus(space: Space, update: SpaceRuntimeUpdate | undefined, connecting: boolean): StatusKind {
  if (connecting) return 'connecting';
  if (!space.connected) return 'sign-in';
  if (!space.runtime_url) return 'connect';
  if (!update || update.installed_version === update.target_version) return 'ready';
  if (update.state === 'checking' || update.state === 'staged' || update.code === 'legacy_running') return 'updating';
  if (update.state === 'deferred' && update.code === 'busy') return 'waiting';
  if (update.state === 'deferred' || update.state === 'error') return 'failed';
  return 'ready';
}

const TONE: Record<StatusKind, string> = { 'sign-in': '', connect: '', connecting: '', updating: '', waiting: 'warn', failed: 'bad', ready: 'ok' };

/** Where the connection stands and the one button that moves it on. */
export function SpaceStatus({ space, update, connecting, error, onContinue, onConnect, onRetry, onOpen }: {
  space: Space; update?: SpaceRuntimeUpdate; connecting: boolean; error: string;
  onContinue(): void; onConnect(): void; onRetry(): void; onOpen(): void;
}) {
  const kind = spaceStatus(space, update, connecting);
  const target = update?.target_version ?? '', installed = update?.installed_version;
  const works = kind === 'connecting' || kind === 'updating';
  const text = {
    'sign-in': t('space.stSignInText'),
    connect: t('space.stConnectText'),
    connecting: t('space.stConnectingText'),
    updating: t('space.stUpdatingText'),
    waiting: t('space.stWaitingText'),
    failed: [update?.code && t(`space.moduleCode.${update.code}`), installed && t('space.stFailedText', { version: installed })].filter(Boolean).join(' '),
    ready: installed ? t('space.stReadyText', { version: installed }) : t('space.stReadyPlain'),
  }[kind];
  return <div className={`alert space-status ${TONE[kind]}`} role="status" aria-busy={works || undefined}>
    {works ? <span className="spin" aria-hidden="true" /> : <Icon name={kind === 'ready' ? 'check' : kind === 'failed' || kind === 'waiting' ? 'alert' : 'globe'} />}
    <div className="grow">
      <b>{t(`space.st.${kind}`, { version: target })}</b>
      <p>{text}</p>
      {error && <p role="alert">{error}</p>}
      <div className="acts">
        {kind === 'sign-in' && <button type="button" className="btn btn-primary" onClick={onContinue}>{t('space.stContinue')}</button>}
        {kind === 'connect' && <button type="button" className="btn btn-primary" onClick={onConnect}>{t('space.autoConnect')}</button>}
        {kind === 'waiting' && <RestartModule space={space} />}
        {kind === 'failed' && <button type="button" className="btn btn-primary" onClick={onRetry}>{t('space.stRetry')}</button>}
        {(kind === 'ready' || kind === 'failed' || kind === 'waiting') && <button type="button" className={`btn ${kind === 'ready' ? 'btn-primary' : 'btn-secondary'}`} onClick={onOpen}>{t('space.stOpen')}</button>}
      </div>
    </div>
  </div>;
}

/** Signing in, connecting and updating a platform space: one step at a time. */
function PlatformConnection({ space, done, extra }: { space: Space; done(): void; extra: React.ReactNode }) {
  const update = useSpaces(s => s.runtimeUpdates[space.id]);
  const pending = useSpaces(s => s.runtimeUpdatePending[space.id]);
  const [connecting, setConnecting] = useState(false);
  const [error, setError] = useState('');
  useEffect(() => { if (!remoteClient && !spaceClient) void useSpaces.getState().loadRuntimeUpdate(space.id); }, [space.id]);
  const run = (work: () => Promise<unknown>) => {
    setConnecting(true); setError('');
    void work().catch((e) => setError(connectError(e))).finally(() => setConnecting(false));
  };
  const connect = async () => {
    const { space: saved } = await transport.request({ type: 'ConnectSpaceRuntime', space_id: space.id, url: '', token: '' });
    useSpaces.getState().replace(saved); reconnectSpace(space.id);
    void useSpaces.getState().checkRuntimeUpdate(space.id);
  };
  const check = () => void useSpaces.getState().checkRuntimeUpdate(space.id);
  const open = () => { useSpaces.getState().select(space.id); done(); };
  return <>
    <SpaceStatus space={space} update={update} connecting={connecting} error={error} onConnect={() => run(connect)} onRetry={check} onOpen={open}
      onContinue={() => run(async () => { await useSpaces.getState().refresh(space.id); if (space.runtime_url) reconnectSpace(space.id); else await connect(); })} />
    <details className="space-more"><summary>{t('space.stMore')}</summary><div className="stack">
      <p className="t3 mono">{space.url}</p>
      {update && <p className="xs t3">{[update.installed_version ? t('space.moduleInstalled', { version: update.installed_version }) : t('space.moduleUnknown'), t('space.moduleTarget', { version: update.target_version })].join(' ')}</p>}
      <button type="button" className="btn btn-secondary" disabled={connecting} onClick={() => run(() => transport.request({ type: 'OpenSpace', space_id: space.id }))}>{t('space.openSignIn')}</button>
      <button type="button" className="btn btn-secondary" disabled={connecting || !space.connected} onClick={() => run(connect)}>{t('space.stReconnect')}</button>
      <button type="button" className="btn btn-secondary" disabled={pending || update?.state === 'checking'} onClick={check}>{t('space.moduleCheck')}</button>
      <ManualConnection key={`runtime:${space.id}`} space={space} done={done} />
      {extra}
    </div></details>
  </>;
}

function ManualConnection({ space, done }: { space: Space; done(): void }) {
  const [url, setUrl] = useState(space.runtime_url ?? '');
  const [token, setToken] = useState('');
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const stored = !!space.runtime_url && url.trim() === space.runtime_url;
  return <details open={space.adapter === 'browser_runtime'}><summary>{t('space.manualConnect')}</summary><div className="stack">
    {error && <p role="alert">{error}</p>}
    <UrlField label={t('space.runtimeUrl')} value={url} onChange={setUrl} />
    <label>{t('space.runtimeKey')}<input className="input" type="password" autoComplete="off" value={token} onChange={(e) => setToken(e.target.value)} /></label>
    <button className="btn btn-primary" disabled={busy || !url.trim() || (!token.trim() && !stored) || (!space.connected && space.adapter !== 'browser_runtime')} onClick={() => {
      setBusy(true); setError('');
      void (stored && !token.trim() ? transport.request({ type: 'RefreshSpace', space_id: space.id }) : transport.request({ type: 'ConnectSpaceRuntime', space_id: space.id, url: url.trim(), token: token.trim() })).then(({ space: saved }) => {
        setToken(''); useSpaces.getState().replace(saved); useSpaces.setState({ legacy: false }); reconnectSpace(space.id); done();
      }).catch((e) => setError(String(e))).finally(() => setBusy(false));
    }}>{t('space.runtimeConnect')}</button>
  </div></details>;
}

export function SpaceDialogs() {
  const creating = useSpaces((s) => s.creating);
  const id = useSpaces((s) => s.dialogId);
  const space = useSpaces((s) => s.profiles.find((p) => p.id === id));
  const [name, setName] = useState(''); const [url, setUrl] = useState('');
  const [adapter, setAdapter] = useState('web_platform');
  const [error, setError] = useState(''); const [busy, setBusy] = useState(false);
  const [host, setHost] = useState<string | null>(null);
  const ssh = adapter === SSH;
  const close = () => { useSpaces.setState({ creating: false, dialogId: null }); setError(''); };
  const run = async (work: () => Promise<unknown>) => { setBusy(true); setError(''); try { await work(); } catch (e) { setError(String(e)); } finally { setBusy(false); } };
  if (creating) return <Modal title={t("space.add")} onClose={close} footer={<button className="btn btn-primary" disabled={busy || (ssh ? !host : !name.trim() || !url.trim())} onClick={() => void run(async () => {
    const { space: saved } = await transport.request({ type: 'SaveSpace', space: { id: '', name: name.trim() || host || '', url: ssh ? host! : url, adapter, projects: [], engines: [], connected: false, error: null, policy: { demo_branch: ssh ? null : 'demo', production_branch: ssh ? null : 'main', notes: adapter === 'web_platform' ? 'Preview servers must bind to 0.0.0.0. Publish previews through the platform port controls.' : '' } } });
    useSpaces.getState().replace(saved); useSpaces.getState().select(saved.id); useSpaces.setState({ creating: false, dialogId: saved.id }); setName(''); setUrl(''); setHost(null);
  })}>{t("space.connect")}</button>}><div className="stack"><label>{t("space.adapter")}<select className="input" value={adapter} onChange={(e) => setAdapter(e.target.value)}><option value="web_platform">{t('space.platform')}</option><option value="browser_runtime">{t("space.generic")}</option><option value={SSH}>{t('ssh.adapter')}</option></select></label>{!ssh && <p className="xs t3">{t('space.platformNote')}</p>}<label>{t("space.name")}<input className="input" value={name} placeholder={host ?? undefined} onChange={(e) => setName(e.target.value)} /></label>{ssh ? <SshNew onReady={setHost} /> : <UrlField label={t('space.url')} value={url} onChange={setUrl} />}{error && <p role="alert">{error}</p>}</div></Modal>;
  if (!space) return null;
  if (space.adapter === SSH) return <SshDialog key={space.id} space={space} onClose={close} rules={<SpaceRules key={`rules:${space.id}`} space={space} />} />;
  const extra = <>
    <SpaceRules key={space.id} space={space} />
    <button className="btn btn-ghost" disabled={busy} onClick={() => {
      if (!window.confirm(t('space.removeConfirm'))) return;
      void run(async () => {
        await transport.request({ type: 'DeleteSpace', space_id: space.id });
        if (useSpaces.getState().activeId === space.id) useSpaces.getState().select(null);
        useSpaces.setState((s) => ({ profiles: s.profiles.filter((p) => p.id !== space.id) })); close();
      });
    }}>{t('space.remove')}</button>
  </>;
  return <Modal className="space-connection-modal" title={space.name} onClose={close} footer={<button className="btn btn-ghost" disabled={busy} onClick={() => void run(async () => { await transport.request({ type: 'CloseSpace', space_id: space.id }); useSpaces.getState().replace({ ...space, connected: false }); if (useSpaces.getState().activeId === space.id) useSpaces.getState().select(null); close(); })}>{t("space.disconnect")}</button>}>
    <div className="space-connection-grid"><div className="space-connection-preview"><p className="t3">{t("space.signInNote")}</p><ConnectionBrowser key={space.id} space={space} /></div><div className="stack space-connection-form">
    {error && <p role="alert">{error}</p>}
    {space.adapter === 'web_platform' ? <PlatformConnection key={`platform:${space.id}`} space={space} done={close} extra={extra} /> : <>
      <p className="t3 mono">{space.url}</p>
      <button className="btn btn-secondary" disabled={busy} onClick={() => void run(async () => { await transport.request({ type: 'OpenSpace', space_id: space.id }); })}>{t('space.openSignIn')}</button>
      <ManualConnection key={`runtime:${space.id}`} space={space} done={close} />
      {extra}
    </>}</div></div>
  </Modal>;
}
