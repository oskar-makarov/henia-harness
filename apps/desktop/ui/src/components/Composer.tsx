import type { MessageOrigin } from '@protocol/MessageOrigin';
import type { ChildReport } from '../lib/childReport';
import { queuedChildReport } from '../lib/childReport';
import { ChildReportCard } from './ChildReportCard';
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import type { LimitWait, ModelInfo, PermissionMode } from '../protocol/types';
import type { QueueState } from '../state/view';
import { useActive, useApp } from '../state/store';
import { remoteClient, transport } from '../transport';
import { credentialName } from '../lib/secrets';
import { emptyDraft, secretRef, SecretDialog, type SecretDraft } from '../screens/Secrets';
import { t, type Key } from '../i18n';
import { cx, fmtCost, fmtPrice, fmtSpan, fmtTokens } from '../lib/format';
import type { CostEstimate } from '@protocol/CostEstimate';
import { estimateText, hasEngines } from '../lib/engines';
import { Elapsed, Icon, Menu, Modal, useNow, type MenuTrigger } from './ui';
import { confirmPresence } from '../remote/presence';
import { spaceClient } from '../lib/spaceClient';
import { PickMenu, type PickItem } from './PickMenu';
import { isMac } from './WindowControls';
import { ScheduleForm } from './Schedules';
import { Picker } from './McpInsert';
import { useSlash } from './SlashMenu';
import { onComposerInsert } from '../lib/composerBus';
import { MicButton } from './Voice';
import { loadWorkspace, saveWorkspace, setDraft } from '../lib/workspace';
import { openScope, ScopeChip } from './Scope';
import { fileName, saveAttachment, withAttachments } from '../lib/attachments';
import { pickFolder, projectName } from '../lib/folder';
import { AttachmentCard } from './AttachmentCard';
import { attachmentShots, isImagePath } from '../lib/gallery';
import { localControlsAvailable } from '../lib/availability';

const MODES: { id: PermissionMode; label: Key; note: Key }[] = [
  { id: 'ask', label: 'mode.ask', note: 'mode.ask.note' },
  { id: 'auto', label: 'mode.auto', note: 'mode.auto.note' },
  { id: 'accept_edits', label: 'mode.acceptEdits', note: 'mode.acceptEdits.note' },
  { id: 'plan', label: 'mode.plan', note: 'mode.plan.note' },
  { id: 'full_access', label: 'mode.full', note: 'mode.full.note' },
];

/** The shortcut that sends a message into the running work at once. */
export const sendNowKey = () => t(isMac ? 'key.sendNowMac' : 'key.sendNow');

export function ToolsBadge({ m }: { m: ModelInfo }) {
  if (m.supports_tools === false) return <span className="badge sq warn">{t('model.noTools')}</span>;
  if (m.supports_tools === null) return <span className="badge sq">{t('model.toolsUnknown')}</span>;
  return <span className="badge sq ok">{t('model.tools')}</span>;
}

export const price = (m: ModelInfo) => (m.input_usd != null && m.output_usd != null ? t('model.price', { in: fmtPrice(m.input_usd), out: fmtPrice(m.output_usd) }) : t('model.noPrice'));

/** The model picker: one group per provider, a search over all of them. By default it
    switches the model of the active session. */
export function ModelMenu({ onPick, trigger }: { onPick?: (providerId: string, model: string) => void; trigger?: MenuTrigger } = {}) {
  const providers = useApp((s) => s.providers);
  const models = useApp((s) => s.models);
  const shown = useApp((s) => s.shown);
  const { setModel, setView, loadModels, fail } = useApp.getState();
  const current = useActive((s) => s.summary.model);
  const providerId = useActive((s) => s.summary.provider_id);
  const provider = providers.find((p) => p.id === providerId);
  const busy = useApp((s) => !!s.activeId && !!s.engineBusy[s.activeId]);

  // The list of the session's provider is fetched once, when first needed.
  useEffect(() => {
    if (providerId && !models[providerId]) loadModels(providerId).catch(() => undefined);
  }, [providerId, models, loadModels]);

  const loaded = providers.filter((p) => models[p.id]?.length);
  const items: PickItem[] = loaded.flatMap((p) =>
    models[p.id]
      .filter((m) => !shown[p.id] || shown[p.id].includes(m.id) || m.id === current)
      .map((m) => ({
        id: m.id,
        label: m.id,
        mono: true,
        group: p.id,
        selected: p.id === providerId && m.id === current,
        end: m.context_length ? <span className="num">{fmtTokens(m.context_length)}</span> : null,
      })),
  );
  return (
    <PickMenu
      items={items}
      groups={loaded.map((p) => ({ id: p.id, label: p.name, icon: 'cpu' }))}
      loading={!loaded.length}
      onPick={(item) => (onPick ?? setModel)(item.group!, item.id)}
      trigger={
        trigger ??
        ((p) => (
          <button type="button" className="pill-select" aria-busy={busy} {...p} disabled={busy} data-tip={busy ? t('engine.switching') : undefined}>
            <Icon name="cpu" />{provider && <span className="t3">{provider.name}</span>}<span className="trunc">{current ?? t('model.choose')}</span>{busy ? <span className="spin" role="status" aria-label={t('engine.switching')} /> : <Icon name="down" />}
          </button>
        ))
      }
      footer={(close) => (
        <>
          {providers
            .filter((p) => !models[p.id])
            .map((p) => (
              <button key={p.id} type="button" role="menuitem" className="mi" onClick={() => loadModels(p.id).catch(fail)}>
                <Icon name="refresh" size="sm" /><span className="trunc">{t('model.loadOf', { name: p.name })}</span>
              </button>
            ))}
          {!remoteClient && <button type="button" role="menuitem" className="mi" onClick={() => { setView('providers'); close(); }}>
            <Icon name="sliders" size="sm" /><span className="trunc">{t('model.manage')}</span>
          </button>}
        </>
      )}
    />
  );
}

/** The selectors an external agent offers, such as its model or reasoning level, as it
    reports them. Its own mode is left out: Henia's mode below sets it. */
function AgentOptions() {
  const sessionId = useApp((s) => s.activeId);
  const changeEngine = useApp((s) => s.changeEngine);
  const engine = useActive((s) => s.summary.engine);
  const busy = useApp((s) => (s.activeId ? s.engineBusy[s.activeId] : undefined));
  if (!engine || !sessionId) return null;
  const name = engine.agent_name ?? engine.agent_id ?? '';
  // A phone may set only the model and reasoning options; the core refuses the rest.
  const phoneMay = (o: { category: string | null }) => ['model', 'thought_level', 'model_config'].includes(o.category ?? '');
  const options = engine.options.filter((o) => o.category !== 'mode' && (!remoteClient || phoneMay(o)));
  return (
    <>
      {engine.agent_picks_model && !engine.options.some((o) => o.category === 'model') && (
        <span className="pill-select static" data-tip={t('agent.picksModel', { agent: name })}><Icon name="cpu" /><span className="trunc">{t('agent.modelByAgent')}</span></span>
      )}
      {options.map((o) => busy && busy !== o.id ? <span key={o.id} className="pill-select skel" aria-hidden="true" /> : (
        <PickMenu
          key={o.id}
          title={o.name}
          items={o.values.map((v) => ({ id: v.value, label: v.name, note: v.description, selected: v.value === o.current }))}
          onPick={(v) => void changeEngine(o.id, (id) => transport.request({ type: 'SetAgentOption', session_id: id, option_id: o.id, value: v.id }))}
          trigger={(p) => (
            <button type="button" className="pill-select" aria-label={o.name} aria-busy={busy === o.id} data-tip={busy === o.id ? t('engine.switching') : o.name} {...p} disabled={busy === o.id}>
              <Icon name={o.category === 'model' ? 'cpu' : 'sliders'} />
              <span className="trunc">{o.values.find((v) => v.value === o.current)?.name ?? o.current}</span>
              {busy === o.id ? <span className="spin" role="status" aria-label={t('engine.switching')} /> : <Icon name="down" />}
            </button>
          )}
        />
      ))}
    </>
  );
}

/** The session's model by name, where it cannot be changed. */
function FixedModel() {
  const model = useActive((s) => s.summary.model);
  if (!model) return null;
  return <span className="pill-select static"><Icon name="cpu" /><span className="trunc">{model}</span></span>;
}

/** Henia's permission mode, the one mode control. For an agent it also sets the agent's own. */
function ModeMenu() {
  const mode = useActive((s) => s.summary.permission_mode) ?? 'ask';
  const agent = useActive((s) => s.summary.engine.kind === 'agent') ?? false;
  const setMode = useApp((s) => s.setMode);
  const [askFull, setAskFull] = useState(false);
  // A phone is easy to tap by accident and is not where the work runs: full access takes a
  // second, explicit answer and then the face, fingerprint or PIN, as "Allow once" does.
  const pick = (next: PermissionMode) => {
    if (remoteClient && next === 'full_access' && mode !== 'full_access') setAskFull(true);
    else setMode(next);
  };
  const confirmFull = async () => {
    setAskFull(false);
    if (await confirmPresence()) setMode('full_access');
  };
  return (
    <>
    <PickMenu
      title={t('mode.title')}
      items={MODES.map((m) => ({ id: m.id, label: t(m.label), note: t(m.note), selected: m.id === mode }))}
      onPick={(m) => pick(m.id as PermissionMode)}
      trigger={(p) => (
        <button type="button" className="pill-select" {...p}>
          <Icon name="shield" /><span className="trunc">{t(MODES.find((m) => m.id === mode)!.label)}</span><Icon name="down" />
        </button>
      )}
      footer={
        agent || remoteClient
          ? undefined
          : (close) => (
              <button type="button" role="menuitem" className="mi" onClick={() => { openScope(); close(); }}>
                <Icon name="square" size="sm" /><span className="trunc">{t('scope.menu')}</span>
                <span className="end"><kbd>{t('scope.command')}</kbd></span>
              </button>
            )
      }
    />
    {askFull && (
      <Modal
        title={t('mode.fullAsk')}
        onClose={() => setAskFull(false)}
        footer={<>
          <button type="button" className="btn btn-ghost" data-autofocus onClick={() => setAskFull(false)}>{t('common.cancel')}</button>
          <button type="button" className="btn btn-danger" onClick={() => void confirmFull()}>{t('mode.fullYes')}</button>
        </>}
      >
        <p>{t('mode.fullAskText')}</p>
      </Modal>
    )}
    </>
  );
}

/** A file on its way into the message: saving, or saved at `path`. */
interface Attached {
  key: string;
  name: string;
  path: string | null;
  preview?: File;
}

/** "+": attach files (also by dropping or pasting them) and add working folders. */
/** Everything that goes into the message besides its text: files, folders, data from a
 *  connector, and sending it later on a schedule. The last two open in the same popover. */
function AddMenu({ onFiles, text, onScheduled, onInsert }: { onFiles: (files: File[]) => void; text: string; onScheduled: () => void; onInsert: (text: string) => void }) {
  const input = useRef<HTMLInputElement>(null);
  const [view, setView] = useState<'menu' | 'connector' | 'schedule'>('menu');
  const id = useApp((s) => s.activeId);
  const roots = useActive((s) => s.summary.extra_roots) ?? [];
  const fail = useApp((s) => s.fail);
  const addFolder = async () => {
    const folder = await pickFolder(t('composer.addFolder'));
    if (folder && id) await transport.request({ type: 'SetSessionRoots', session_id: id, roots: [...roots, folder] }).catch(fail);
  };
  return (
    <>
      <input
        ref={input}
        type="file"
        multiple
        hidden
        onChange={(e) => {
          onFiles(Array.from(e.target.files ?? []));
          e.target.value = '';
        }}
      />
      <Menu
        side="top"
        className={view === 'schedule' ? undefined : 'pick'}
        wide={view === 'schedule'}
        onOpen={() => setView('menu')}
        trigger={(p) => (
          <button type="button" className="btn btn-ghost btn-sm btn-icon comp-add" aria-label={t('composer.add')} data-tip={t('composer.add')} {...p}>
            <Icon name="plus" size="sm" />
          </button>
        )}
      >
        {(close) => view === 'connector' ? <Picker onInsert={onInsert} close={close} />
          : view === 'schedule' ? (
            <div className="sched-pop">
              <div className="mh caps">{t('sched.new')}</div>
              <ScheduleForm prompt={text} onDone={(created) => { if (created) onScheduled(); close(); }} />
            </div>
          ) : (
          <>
            <button type="button" role="menuitem" className="mi" onClick={() => { close(); input.current?.click(); }}>
              <Icon name="file" size="sm" /><span className="trunc">{t('composer.attach')}</span>
            </button>
            {!remoteClient && <button type="button" role="menuitem" className="mi" onClick={() => { close(); void addFolder(); }}>
              <Icon name="folder" size="sm" /><span className="trunc">{t('composer.addFolder')}</span>
            </button>}
            {!remoteClient && <button type="button" role="menuitem" className="mi" onClick={() => setView('connector')}>
              <Icon name="plug" size="sm" /><span className="trunc">{t('mcpIns.title')}</span>
            </button>}
            {!remoteClient && <button type="button" role="menuitem" className="mi" onClick={() => setView('schedule')}>
              <Icon name="clock" size="sm" /><span className="trunc">{t('sched.open')}</span>
            </button>}
          </>
        )}
      </Menu>
    </>
  );
}

/** The files and folders that go with the next message, each with a remove button. */
function Chips({ files, onRemove }: { files: Attached[]; onRemove: (key: string) => void }) {
  const id = useApp((s) => s.activeId);
  const roots = useActive((s) => s.summary.extra_roots) ?? [];
  const agent = useActive((s) => s.summary.engine.kind === 'agent') ?? false;
  const fail = useApp((s) => s.fail);
  const gallery = attachmentShots(files);
  if (!files.length && !roots.length) return null;
  return (
    <div className="comp-chips">
      {roots.map((root) => (
        <span key={root} className="comp-chip" data-tip={agent ? `${root}. ${t('composer.folderNext')}` : root}>
          <Icon name="folder" size="xs" />
          <span className="trunc">{projectName(root)}</span>
          <button type="button" className="xbtn" aria-label={t('composer.removeFolder', { name: projectName(root) })} onClick={() => id && transport.request({ type: 'SetSessionRoots', session_id: id, roots: roots.filter((r) => r !== root) }).catch(fail)}>
            <Icon name="x" size="xs" />
          </button>
        </span>
      ))}
      {files.map((f) => (
        <AttachmentCard key={f.key} path={f.path} name={f.name} gallery={gallery} localFile={f.preview} foreground onRemove={() => onRemove(f.key)} />
      ))}
    </div>
  );
}

const QUEUE_STATE: Record<QueueState, Key> = { queued: 'queue.state.queued', sending: 'queue.state.sending', delivered: 'queue.state.delivered' };

/** One queued message: send it now, edit it while it waits, or take it back. */
function Queued({ queueId, text, state, position, origin, report }: { queueId: string; text: string; state: QueueState; position: number; origin?: MessageOrigin; report?: ChildReport }) {
  const { sendNow, editQueued, cancelQueued } = useApp.getState();
  const [draft, setDraft] = useState<string | null>(null);
  const canAct = state === 'queued';
  const child = queuedChildReport({ origin, report });
  if (child) return (
    <div role="listitem">
      <ChildReportCard report={child} text={text} />
      <span className="q-state">{t(QUEUE_STATE[state])}</span>
      {canAct && <button type="button" className="q-now" onClick={() => sendNow(queueId)}>{t('queue.sendNow')}</button>}
    </div>
  );
  if (draft !== null) {
    return (
      <span className="queued editing">
        <Icon name="pencil" size="sm" />
        <input
          className="queued-in"
          autoFocus
          aria-label={t('queue.edit')}
          value={draft}
          onChange={(e) => setDraft(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && draft.trim()) {
              editQueued(queueId, draft.trim());
              setDraft(null);
            }
            if (e.key === 'Escape') setDraft(null);
          }}
          onBlur={() => setDraft(null)}
        />
      </span>
    );
  }
  return (
    <span className={cx('queued', state)} aria-label={t('queue.item', { position, text })}>
      {state === 'sending' ? <span className="spin" /> : <Icon name={state === 'delivered' ? 'check' : 'queue'} size="sm" />}
      <span className="q-state">{t(QUEUE_STATE[state])}</span>
      <span className="trunc">{text}</span>
      {canAct && (
        <>
          <button type="button" className="q-now" onClick={() => sendNow(queueId)}>
            {t('queue.sendNow')}
          </button>
          <button type="button" className="xbtn" aria-label={t('queue.edit')} data-tip={t('queue.edit')} onClick={() => setDraft(text)}>
            <Icon name="pencil" />
          </button>
          <button type="button" className="xbtn" aria-label={t('queue.remove')} data-tip={t('queue.remove')} onClick={() => cancelQueued(queueId)}>
            <Icon name="x" />
          </button>
        </>
      )}
    </span>
  );
}

/** Read once: whether the estimate is wanted next to Send. Settings change it for the next window. */
let estimateWanted: Promise<boolean> | null = null;
export const resetEstimateSetting = () => {
  estimateWanted = null;
};

/** A rough price of the message next to Send, only when the setting asks for it. */
function Estimate({ text }: { text: string }) {
  const id = useApp((s) => s.activeId);
  const agent = useActive((s) => s.summary.engine.kind === 'agent') ?? false;
  const [on, setOn] = useState(false);
  const [estimate, setEstimate] = useState<{ text: string; value: CostEstimate } | null>(null);
  useEffect(() => {
    if (!localControlsAvailable() || !hasEngines()) return;
    estimateWanted ??= transport.request({ type: 'GetEngineSettings' }).then((r) => r.settings.show_estimate, () => false);
    void estimateWanted.then(setOn);
  }, []);
  useEffect(() => {
    if (!localControlsAvailable() || !on || !id || !text.trim()) return;
    const timer = setTimeout(() => {
      transport.request({ type: 'EstimateCost', session_id: id, text }).then((r) => setEstimate({ text, value: r.estimate }), () => setEstimate(null));
    }, 400);
    return () => clearTimeout(timer);
  }, [on, id, text]);
  // Only an estimate of what is typed now: an older one waits for its update.
  if (!on || !text.trim() || !estimate) return null;
  const value = estimate.value;
  const tip = estimateText(value.usd, value.input_tokens, value.output_tokens, value.cached_tokens, agent);
  return (
    <span className="xs t3 comp-est" data-tip={tip} aria-label={tip}>
      {agent ? t('estimate.agent') : value.usd == null ? '' : t('estimate.about', { cost: fmtCost(value.usd) })}
    </span>
  );
}

/** Once the limit of the engine a session left has reset: a quiet offer to go back. */
function ReturnOffer() {
  const id = useApp((s) => s.activeId);
  const relay = useActive((s) => s.summary.relay);
  const busy = useActive((s) => s.busy) ?? false;
  const now = useNow(30_000);
  if (!relay || relay.until == null || relay.until > now || busy || !id) return null;
  return (
    <div className="comp-status comp-return" role="status">
      <Icon name="node" size="sm" />
      <span className="trunc grow">{t('engines.returnReady', { engine: relay.label })}</span>
      <button type="button" className="btn btn-ghost btn-sm" onClick={() => transport.request({ type: 'ReturnToEngine', session_id: id }).catch(useApp.getState().fail)}>
        {t('engines.returnAction', { engine: relay.label })}
      </button>
    </div>
  );
}

/** What the composer says while a limit pauses the turn. */
function PausedText({ wait }: { wait: LimitWait }) {
  const now = useNow();
  if (wait.kind === 'balance') return <>{t('composer.pausedBalance')}</>;
  if (wait.kind === 'backoff') return <>{t('composer.pausedRetry')}</>;
  if (wait.kind === 'offline') return <>{t('composer.pausedOffline')}</>;
  return <>{wait.until === null ? t('composer.pausedWait') : t('composer.pausedLimit', { span: fmtSpan(wait.until - now) })}</>;
}

export function Composer({ onResize }: { onResize: (height: number) => void }) {
  const sessionId = useApp((s) => s.activeId);
  // Text typed but not sent stays with its session, also across a restart.
  const revision = useRef(0);
  const [text, setTextState] = useState(() => (sessionId ? (loadWorkspace().drafts[sessionId] ?? '') : ''));
  const setText = useCallback(
    (next: string | ((x: string) => string)) => {
      revision.current++;
      setTextState((x) => {
        const value = typeof next === 'function' ? next(x) : next;
        if (sessionId) setDraft(sessionId, value);
        return value;
      });
    },
    [sessionId],
  );
  const wrap = useRef<HTMLDivElement>(null);
  const area = useRef<HTMLTextAreaElement>(null);
  const busy = useActive((s) => s.busy) ?? false;
  const queued = (useActive((s) => s.queued) ?? []).filter((input) => !queuedChildReport(input));
  const startedAt = useActive((s) => s.turn_started_at) ?? 0;
  const state = useActive((s) => s.summary.state);
  const hasModel = useActive((s) => !!s.summary.model || s.summary.engine.kind === 'agent') ?? false;
  const wait = useActive((s) => s.summary.limit_wait);
  const asked = useActive((s) => s.questions?.some((q) => q.wait));
  const isAgent = useActive((s) => s.summary.engine.kind === 'agent') ?? false;
  const { send, sendTextNow, stop, fail } = useApp.getState();
  const canSendNow = busy;
  const [files, setFilesState] = useState<Attached[]>(() => sessionId ? loadWorkspace().attachments[sessionId] ?? [] : []);
  const uploads = useRef(new Map<string, AbortController>());
  const mounted = useRef(true);
  const sending = useRef(false);
  const [submitting, setSubmitting] = useState(false);
  useEffect(() => {
    mounted.current = true;
    const pending = uploads.current;
    return () => { mounted.current = false; for (const controller of pending.values()) controller.abort(); pending.clear(); };
  }, []);
  const setFiles = useCallback((next: Attached[] | ((files: Attached[]) => Attached[])) => {
    setFilesState((files) => {
      const value = typeof next === 'function' ? next(files) : next;
      if (sessionId) saveWorkspace((w) => {
        delete w.attachments[sessionId];
        const ready = value.filter((f): f is Attached & { path: string } => f.path !== null);
        if (ready.length) w.attachments[sessionId] = ready.map(({ key, name, path }) => ({ key, name, path }));
      });
      return value;
    });
  }, [sessionId]);
  const [dropping, setDropping] = useState<HTMLElement | null>(null);
  const project = useApp((s) => s.projectPath);
  // A key pasted into the message: offered to the vault, so it does not go to the model.
  const [pastedKey, setPastedKey] = useState<{ value: string; name: string } | null>(null);
  const [secretForm, setSecretForm] = useState<SecretDraft | null>(null);
  const [savedRef, setSavedRef] = useState<string | null>(null);
  const attach = useCallback(
    (list: File[]) => {
      if (!sessionId || !list.length) return;
      for (const file of list) {
        const key = `${Date.now()}-${Math.random()}`;
        const controller = new AbortController();
        uploads.current.set(key, controller);
        setFiles((x) => [...x, { key, name: file.name || t('composer.pasted'), path: null, preview: file.type.startsWith('image/') || isImagePath(file.name) ? file : undefined }]);
        void saveAttachment(sessionId, file, controller.signal).then(
          (path) => { if (!controller.signal.aborted) setFiles((x) => x.map((f) => (f.key === key ? { ...f, name: fileName(path), path } : f))); },
          (error: unknown) => {
            if (controller.signal.aborted) return;
            setFiles((x) => x.filter((f) => f.key !== key));
            fail(error);
          },
        ).finally(() => uploads.current.delete(key));
      }
    },
    [sessionId, fail, setFiles],
  );
  // Files dropped anywhere on the dialog are attached like the ones picked with "+".
  useEffect(() => {
    const host = wrap.current?.closest<HTMLElement>('.main') ?? wrap.current?.parentElement;
    if (!host) return;
    let depth = 0;
    const files = (e: DragEvent) => !!e.dataTransfer?.types.includes('Files');
    const enter = (e: DragEvent) => { if (!files(e)) return; e.preventDefault(); depth++; setDropping(host); };
    const over = (e: DragEvent) => { if (files(e)) e.preventDefault(); };
    const leave = (e: DragEvent) => { if (files(e) && --depth <= 0) { depth = 0; setDropping(null); } };
    const drop = (e: DragEvent) => {
      if (!files(e)) return;
      e.preventDefault();
      depth = 0;
      setDropping(null);
      attach(Array.from(e.dataTransfer?.files ?? []));
    };
    host.addEventListener('dragenter', enter);
    host.addEventListener('dragover', over);
    host.addEventListener('dragleave', leave);
    host.addEventListener('drop', drop);
    return () => {
      host.removeEventListener('dragenter', enter);
      host.removeEventListener('dragover', over);
      host.removeEventListener('dragleave', leave);
      host.removeEventListener('drop', drop);
    };
  }, [attach]);
  const ready = files.filter((f) => f.path).map((f) => f.path!);
  const saving = files.some((f) => !f.path);
  const canSend = (!!text.trim() || ready.length > 0) && !saving && !submitting;

  // The feed keeps its scrollbar and its last message clear of the composer.
  useLayoutEffect(() => {
    const ro = new ResizeObserver(() => onResize(wrap.current!.offsetHeight));
    ro.observe(wrap.current!);
    return () => ro.disconnect();
  }, [onResize]);

  // A reconnected Office frame mounts while hidden. Measure again when it gains width.
  useLayoutEffect(() => {
    const el = area.current!;
    let width = el.clientWidth;
    let frame = 0;
    const resize = () => {
      if (!el.clientWidth || !el.getClientRects().length) return;
      el.style.height = 'auto';
      el.style.height = `${el.scrollHeight}px`;
    };
    const observer = new ResizeObserver(() => {
      const next = el.clientWidth;
      if (next === width) return;
      width = next;
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(resize);
    });
    observer.observe(el);
    resize();
    return () => { observer.disconnect(); cancelAnimationFrame(frame); };
  }, [text]);

  const slash = useSlash(text, (v) => {
    setText(v);
    area.current?.focus();
  });

  // The palette, a dictation or a skill puts text here.
  useEffect(
    () =>
      onComposerInsert((add, mode) => {
        setText((x) => (mode === 'replace' || !x.trim() ? add : `${x.trimEnd()} ${add}`));
        area.current?.focus();
      }),
    [setText],
  );

  const submit = async (now = false) => {
    const typed = text.trim();
    if ((!typed && !ready.length) || saving || sending.current) return;
    if (!ready.length && slash.runTyped(typed)) {
      setText('');
      return;
    }
    const value = withAttachments(typed, ready);
    const sentRevision = revision.current;
    const sentKeys = new Set(files.map((file) => file.key));
    sending.current = true;
    setSubmitting(true);
    try {
      const accepted = await (now && canSendNow ? sendTextNow(value) : send(value));
      if (!accepted) return;
      if (mounted.current) {
        if (revision.current === sentRevision) setText('');
        setFiles((files) => files.filter((file) => !sentKeys.has(file.key)));
      } else if (sessionId) {
        if (loadWorkspace().drafts[sessionId] === text) setDraft(sessionId, '');
        saveWorkspace((w) => { w.attachments[sessionId] = (w.attachments[sessionId] ?? []).filter((file) => !sentKeys.has(file.key)); });
      }
    } finally {
      sending.current = false;
      if (mounted.current) setSubmitting(false);
    }
  };

  return (
    <div className="comp-wrap" ref={wrap}>
      {dropping && createPortal(<div className="drop-hint" role="status"><Icon name="file" /><span>{t('composer.drop')}</span></div>, dropping)}
      {slash.menu}
      <div className="comp nest">
        {(busy || queued.length > 0 || !hasModel) && (
          <div className="comp-status">
            {busy ? (
              <>
                {wait ? <Icon name="hourglass" size="sm" className="pz" /> : <span className="reins" aria-hidden="true"><i /><i /><i /></span>}
                <span role="status" className="trunc">{wait ? <PausedText wait={wait} /> : <>{state === 'waiting_for_user' ? t(asked ? 'composer.pausedQuestion' : 'composer.pausedApproval') : t('composer.working')} · <Elapsed since={startedAt} /></>}</span>
              </>
            ) : (
              !hasModel && <span role="status" className="warnc">{t('composer.chooseModel')}</span>
            )}
            {queued.length > 0 && (
              <div className="queue" role="list" aria-label={t('queue.title', { count: queued.length })}>
                {queued.map((q, i) => (
                  <Queued key={q.queue_id} queueId={q.queue_id} text={q.text} origin={q.origin} report={q.report} state={q.state} position={i + 1} />
                ))}
              </div>
            )}
          </div>
        )}
        <ReturnOffer />
        {pastedKey && text.includes(pastedKey.value) && (
          <div className="comp-status comp-secret" role="status">
            <Icon name="key" size="sm" />
            <span className="trunc grow">{t('composer.secretSeen')}</span>
            <button type="button" className="btn btn-secondary btn-sm" onClick={() => setSecretForm(emptyDraft(project, pastedKey.value, pastedKey.name))}>{t('composer.saveSecret')}</button>
            <button type="button" className="btn btn-ghost btn-sm" onClick={() => setPastedKey(null)}>{t('composer.keepPasted')}</button>
          </div>
        )}
        {savedRef && (
          <div className="comp-status comp-secret" role="status">
            <Icon name="check" size="sm" className="add" />
            <span className="trunc grow">{t('composer.secretSaved', { ref: savedRef })}</span>
            <button type="button" className="btn btn-ghost btn-sm btn-icon" aria-label={t('common.close')} onClick={() => setSavedRef(null)}><Icon name="x" size="sm" /></button>
          </div>
        )}
        {secretForm && pastedKey && (
          <SecretDialog
            start={secretForm}
            onClose={() => setSecretForm(null)}
            onDone={(_, name) => {
              const value = pastedKey.value;
              setText((x) => x.split(value).join(secretRef(name)));
              setSecretForm(null);
              setPastedKey(null);
              setSavedRef(secretRef(name));
              area.current?.focus();
            }}
          />
        )}
        <Chips files={files} onRemove={(key) => { uploads.current.get(key)?.abort(); uploads.current.delete(key); setFiles((x) => x.filter((f) => f.key !== key)); }} />
        <textarea
          ref={area}
          className="scroll"
          rows={remoteClient && !wait ? 1 : 2}
          value={text}
          aria-label={t('composer.message')}
          {...slash.aria}
          placeholder={wait ? t('composer.placeholderPaused') : busy ? t('composer.placeholderBusy') : t('composer.placeholder')}
          onChange={(e) => setText(e.target.value)}
          onPaste={(e) => {
            const pasted = Array.from(e.clipboardData.files);
            if (!pasted.length) {
              const value = e.clipboardData.getData('text').trim();
              const name = remoteClient ? null : credentialName(value);
              setPastedKey(name ? { value, name } : null);
              if (name) setSavedRef(null);
              return;
            }
            e.preventDefault();
            attach(pasted);
          }}
          onKeyDown={(e) => {
            if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return;
            if (slash.onKeyDown(e)) return;
            if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing && canSend) {
              e.preventDefault();
              // Ctrl+Enter (Cmd+Enter on macOS) sends into the running work at once.
              submit(e.ctrlKey || e.metaKey);
            }
          }}
        />
        <div className="comp-bar">
          <AddMenu onFiles={attach} text={text} onScheduled={() => setText('')} onInsert={(add) => { setText((x) => (x.trim() ? `${x}

${add}` : add)); area.current?.focus(); }} />
          {!remoteClient && <MicButton />}
          <div className="rt">
            <Estimate text={text} />
            {busy && (
              <button type="button" className="btn btn-secondary btn-sm" onClick={stop} aria-keyshortcuts="Control+Escape" aria-label={t('composer.stop')} data-tip={t('composer.stopShortcut')}>
                <Icon name="stop" size="sm" /><span className="stop-l">{t('composer.stop')}</span>
              </button>
            )}
            {canSendNow && (
              <button type="button" className="btn btn-ghost btn-sm" disabled={!canSend} onClick={() => submit(true)}>
                {t('queue.sendNow')}<kbd>{sendNowKey()}</kbd>
              </button>
            )}
            {busy ? (
              <button type="button" className="btn btn-primary btn-sm" disabled={!canSend} aria-label={t('composer.queue')} onClick={() => submit()}>
                <Icon name="queue" size="sm" /><span className="queue-l">{t('composer.queue')}</span><kbd>{t('key.enter')}</kbd>
              </button>
            ) : (
              <button type="button" className="btn btn-primary btn-sm btn-icon" disabled={!canSend} aria-label={t('composer.send')} data-tip={t('composer.send')} onClick={() => submit()}>
                <Icon name="up" size="sm" />
              </button>
            )}
          </div>
        </div>
      </div>
      <div className="comp-opts">
        {/* A phone in a workspace may not change the model there (the computer refuses). */}
        {remoteClient && spaceClient ? <FixedModel /> : isAgent ? <AgentOptions /> : <ModelMenu />}
        <ModeMenu />
        {!remoteClient && <ScopeChip />}
      </div>
    </div>
  );
}
