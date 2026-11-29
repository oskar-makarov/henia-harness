import { useEffect, useState } from 'react';
import type { AgentInfo } from '@protocol/AgentInfo';
import type { DelegationSettings } from '@protocol/DelegationSettings';
import type { IsolationMode } from '@protocol/IsolationMode';
import type { RunTarget } from '@protocol/RunTarget';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { localeSetting, t, type Key, type LocaleSetting } from '../i18n';
import { fmtSpan } from '../lib/format';
import { percent, SCALES, setScale, useScale } from '../lib/scale';
import { remoteClient } from '../transport';
import { isMac } from '../components/WindowControls';
import { shell, type ShellSettings } from '../lib/shell';
import { QuickKeyGroup } from '../components/QuickKeyGroup';
import { VoiceSettingsGroup } from '../components/Voice';
import { type Channel } from '../lib/updates';
import { UpdateStatusRow, updateActions, useUpdateView } from '../components/Updates';
import { Icon } from '../components/ui';
import { Choice, languageOptions, Toggle, useModelOptions } from '../components/rows';
import { Page } from './Settings';
import { CompactionGroup } from './Compaction';
import { restoreEnabled, setRestoreEnabled } from '../lib/workspace';
import { preferredShell, setPreferredShell, shells, terminalsAvailable } from '../lib/terminals';

const SHELL_LABEL: Record<string, Key> = { powershell: 'general.shell.powershell', cmd: 'general.shell.cmd', gitbash: 'general.shell.gitbash' };

/** Windows: which shell new terminals run. Elsewhere it is the user's login shell. */
function ShellRow() {
  const [list, setList] = useState<{ id: string; available: boolean }[]>([]);
  const [value, setValue] = useState(preferredShell);
  useEffect(() => {
    if (terminalsAvailable) void shells().then(setList);
  }, []);
  const options = list.filter((s) => s.available && SHELL_LABEL[s.id]);
  if (options.length < 2) return null;
  return (
    <Choice<string>
      icon="term"
      cat="k-moss"
      label={t('general.terminalShell')}
      note={t('general.terminalShellNote')}
      value={value}
      options={options.map((s) => ({ id: s.id, label: t(SHELL_LABEL[s.id]) }))}
      onChange={(v) => {
        setPreferredShell(v);
        setValue(v);
      }}
    />
  );
}

/** How big everything is drawn, for this computer. The phone keeps its own size. */
function ScaleRow() {
  const scale = useScale((s) => s.scale);
  if (remoteClient) return null;
  return (
    <Choice<string>
      icon="search"
      cat="k-sky"
      label={t('general.scale')}
      note={t('general.scaleNote', { mod: isMac ? 'Cmd' : 'Ctrl' })}
      value={String(scale)}
      options={SCALES.map((v) => ({ id: String(v), label: percent(v) }))}
      onChange={(v) => setScale(Number(v))}
    />
  );
}

function RestoreToggle() {
  const [on, setOn] = useState(restoreEnabled);
  return <Toggle icon="restore" cat="k-sea" label={t('general.restore')} note={t('general.restoreNote')} on={on} onChange={(v) => { setRestoreEnabled(v); setOn(v); }} />;
}
import type { ComputerUseStatus } from '@protocol/ComputerUseStatus';

/** Choices for the longest limit wait, in minutes. */
const MAX_WAITS = [30, 60, 180, 360, 720, 1440];
/** Choices for how many times in a row a turn continues by itself after a limit. */
const MAX_ATTEMPTS = [1, 3, 6, 12, 24];

/** Whether and how long a turn paused by a limit continues by itself. */
function LimitSettingsGroup() {
  const settings = useApp((s) => s.limitSettings);
  const { loadLimitSettings, setLimitSettings } = useApp.getState();
  const [loaded, setLoaded] = useState(false);
  useEffect(() => {
    void loadLimitSettings().finally(() => setLoaded(true));
  }, [loadLimitSettings]);
  return (
    <>
      <div className="caps glist-h">{t('general.limits')}</div>
      {settings ? (
        <div className="glist nest">
          <Toggle icon="hourglass" cat="k-clay" label={t('general.autoContinue')} note={t('general.autoContinueNote')} on={settings.auto_continue} onChange={(auto_continue) => setLimitSettings({ ...settings, auto_continue })} />
          <Choice
            icon="clock"
            cat="k-sea"
            label={t('general.maxWait')}
            note={t('general.maxWaitNote')}
            value={String(settings.max_wait_minutes)}
            options={[...new Set([...MAX_WAITS, settings.max_wait_minutes])].sort((a, b) => a - b).map((m) => ({ id: String(m), label: fmtSpan(m * 60_000) }))}
            onChange={(v) => setLimitSettings({ ...settings, max_wait_minutes: Number(v) })}
          />
          <Choice
            icon="restore"
            cat="k-clay"
            label={t('general.maxAttempts')}
            note={t('general.maxAttemptsNote')}
            value={String(settings.max_attempts)}
            options={[...new Set([...MAX_ATTEMPTS, settings.max_attempts])].sort((a, b) => a - b).map((n) => ({ id: String(n), label: String(n) }))}
            onChange={(v) => setLimitSettings({ ...settings, max_attempts: Number(v) })}
          />
        </div>
      ) : (
        loaded && <p className="xs t3 glist-note">{t('general.limitsMissing')}</p>
      )}
    </>
  );
}

type CloseMode = 'tray' | 'quit';

/** What closing the window does, and notifications while it is hidden. Desktop app only. */
function WindowGroup() {
  const [settings, setSettings] = useState<ShellSettings | null>(null);
  useEffect(() => {
    void shell?.settings().then(setSettings);
  }, []);
  if (!shell || !settings) return null;
  const save = (next: ShellSettings) => {
    setSettings(next);
    void shell!.setSettings(next);
  };
  return (
    <>
      <div className="caps glist-h">{t('general.window')}</div>
      <div className="glist nest">
        <Choice<CloseMode>
          icon="x"
          cat="k-sea"
          label={t('general.closeWindow')}
          note={t('general.closeWindowNote')}
          value={settings.close_to_tray ? 'tray' : 'quit'}
          options={[{ id: 'tray', label: t('general.closeToTray') }, { id: 'quit', label: t('general.closeQuit') }]}
          onChange={(v) => save({ ...settings, close_to_tray: v === 'tray' })}
        />
        <Toggle icon="info" cat="k-acc" label={t('general.notify')} note={t('general.notifyNote')} on={settings.notify} onChange={(notify) => save({ ...settings, notify })} />
      </div>
    </>
  );
}

/** The engine part of a run target as one id: `inherit`, `henia` or `agent:<id>`. */
const engineOf = (r: RunTarget) => (r.kind === 'agent' ? `agent:${r.agent_id}` : r.kind);

/** The engine and model new subsessions and new subagents run on, kept by the core. */
export function DelegationGroup() {
  const henia = useModelOptions();
  const fail = useApp((s) => s.fail);
  const [settings, setSettings] = useState<DelegationSettings | null>(null);
  const [agents, setAgents] = useState<AgentInfo[]>([]);
  const [missing, setMissing] = useState(false);

  useEffect(() => {
    let live = true;
    transport.request({ type: 'GetDelegationSettings', project_path: null }).then(
      (r) => live && setSettings(r.settings),
      () => live && setMissing(true),
    );
    transport.request({ type: 'DetectAgents' }).then(
      (r) => live && setAgents(r.agents.filter((a) => a.status === 'ready')),
      () => undefined,
    );
    return () => {
      live = false;
    };
  }, []);
  if (missing) return <p className="xs t3 glist-note">{t('general.delegationMissing')}</p>;
  if (!settings) return null;

  const engineOptions = [
    { id: 'inherit', label: t('general.sameAsParent') },
    { id: 'henia', label: t('general.heniaEngine') },
    ...agents.map((a) => ({ id: `agent:${a.id}`, label: a.name })),
  ];
  const save = (next: DelegationSettings) => {
    setSettings(next);
    void transport.request({ type: 'SetDelegationSettings', project_path: null, settings: next }).catch(fail);
  };
  const setEngine = (field: 'subsession_target' | 'subagent_target', engine: string): void => {
    const first = henia[0]?.id.split('|');
    const target: RunTarget =
      engine === 'inherit' ? { kind: 'inherit' } : engine === 'henia' ? (first ? { kind: 'henia', provider_id: first[0], model: first[1] } : { kind: 'inherit' }) : { kind: 'agent', agent_id: engine.slice('agent:'.length), model: null };
    save({ ...settings, [field]: target });
  };
  const setModel = (field: 'subsession_target' | 'subagent_target', id: string) => {
    const [provider_id, model] = id.split('|');
    save({ ...settings, [field]: { kind: 'henia', provider_id, model } });
  };

  return (
    <>
      <div className="glist nest">
        <Choice icon="branch" cat="k-sea" label={t('general.delegationMode')} note={t('general.delegationModeNote')}
          value={settings.mode} options={[{ id: 'subsession', label: t('general.subsessions') }, { id: 'subagent', label: t('general.subagents') }]}
          onChange={(mode) => save({ ...settings, mode: mode as DelegationSettings['mode'] })} />
      </div>
      {(['subsession_target', 'subagent_target'] as const).map((field) => {
        const target = settings[field];
        const modelOptions =
          target.kind === 'henia' ? henia : [{ id: '', label: target.kind === 'agent' ? t('general.agentPicks') : t('general.sameAsParent') }];
        return (
          <div key={field}>
            <div className="caps glist-h">{t(field === 'subsession_target' ? 'general.subsessions' : 'general.subagents')}</div>
            <div className="glist nest">
              <Choice icon="node" cat="k-plum" label={t('general.engine')} value={engineOf(target)} options={engineOptions} onChange={(v) => setEngine(field, v)} />
              <Choice icon="cpu" cat="k-acc" label={t('general.model')} value={target.kind === 'henia' ? `${target.provider_id}|${target.model}` : ''} options={modelOptions} onChange={(v) => target.kind === 'henia' && setModel(field, v)} />
            </div>
            <p className="xs t3 glist-note">{t(field === 'subsession_target' ? 'general.subsessionsNote' : 'general.subagentsNote')}</p>
          </div>
        );
      })}
      {!agents.length && <p className="xs t3 glist-note">{t('general.noEngines')}</p>}
      <div className="caps glist-h">{t('general.isolation')}</div>
      <div className="glist nest">
        <Choice<IsolationMode>
          icon="branch"
          cat="k-sea"
          label={t('general.isolationWhere')}
          note={t('general.isolationNote')}
          value={settings.isolation}
          options={[{ id: 'shared', label: t('general.isolationShared') }, { id: 'isolated', label: t('general.isolationIsolated') }]}
          onChange={(isolation) => save({ ...settings, isolation })}
        />
        <div className="gi">
          <span className="tool-ic k-sea"><Icon name="copy" /></span>
          <label className="gi-t" htmlFor="copy-skips"><span className="trunc">{t('general.copySkips')}</span><small>{t('general.copySkipsNote')}</small></label>
          <input
            id="copy-skips"
            className="input mono gi-input"
            defaultValue={settings.copy_skips.join(', ')}
            onBlur={(e) => {
              const copy_skips = e.target.value.split(',').map((s) => s.trim()).filter(Boolean);
              if (copy_skips.join(',') !== settings.copy_skips.join(',')) save({ ...settings, copy_skips });
            }}
          />
        </div>
      </div>
    </>
  );
}

/** Updates: channel, automatic checks, the current version and Check now. */
export function UpdatesPage() {
  const view = useUpdateView();
  const { setSettings } = updateActions;
  return (
    <Page title="update.title" note="update.pageNote">
      <div className="glist nest">
        {view && (
          <>
            <Choice<Channel>
              icon="branch"
              cat="k-plum"
              label={t('update.channel')}
              note={t('update.channelNote')}
              value={view.channel}
              options={[{ id: 'stable', label: t('update.stable') }, { id: 'beta', label: t('update.beta') }]}
              onChange={(channel) => setSettings(channel, view.auto)}
            />
            <Toggle icon="refresh" cat="k-sea" label={t('update.auto')} note={t('update.autoNote')} on={view.auto} onChange={(auto) => setSettings(view.channel, auto)} />
          </>
        )}
        <div className="gi gi-free"><UpdateStatusRow /></div>
      </div>
      {!view && <p className="xs t3 glist-note">{t('update.desktopOnly')}</p>}
    </Page>
  );
}

/** Experimental: the agent sees the screen and works the mouse and keyboard. */
function ComputerUseGroup() {
  const fail = useApp((s) => s.fail);
  const [status, setStatus] = useState<ComputerUseStatus | null>(null);
  useEffect(() => {
    let live = true;
    transport.request({ type: 'GetComputerUse' }).then((r) => live && setStatus(r.status), () => undefined);
    return () => {
      live = false;
    };
  }, []);
  if (!status) return null;
  const set = (enabled: boolean) => {
    setStatus({ ...status, enabled });
    transport.request({ type: 'SetComputerUse', enabled }).then((r) => setStatus(r.status), (e) => {
      setStatus(status);
      fail(e);
    });
  };
  return (
    <>
      <div className="caps glist-h">{t('general.experimental')}</div>
      <div className="glist nest">
        {status.supported ? (
          <Toggle icon="monitor" cat="k-rose" label={t('general.computerUse')} note={t('general.computerUseNote')} on={status.enabled} onChange={set} />
        ) : (
          <div className="gi"><span className="tool-ic k-rose"><Icon name="monitor" /></span><span className="gi-t"><span className="trunc">{t('general.computerUse')}</span><small>{status.reason ?? t('general.computerUseNo')}</small></span><span className="badge">{t('general.unsupported')}</span></div>
        )}
      </div>
    </>
  );
}

/** Language and theme, what children run on, limits, the window and experiments. */
export function General() {
  const { setLanguage, toggleTheme } = useApp.getState();
  const theme = useApp((s) => s.theme);

  return (
    <Page title="settings.general" note="general.pageNote">
        <div className="caps glist-h first">{t('general.interface')}</div>
        <div className="glist nest">
          <Choice<LocaleSetting>
            icon="globe"
            cat="k-sky"
            label={t('general.language')}
            note={t('general.languageNote')}
            value={localeSetting()}
            options={languageOptions(true)}
            onChange={setLanguage}
          />
          <Choice<'light' | 'dark'> icon={theme === 'dark' ? 'moon' : 'sun'} cat="k-acc" label={t('setup.theme')} value={theme} options={[{ id: 'light', label: t('setup.light') }, { id: 'dark', label: t('setup.dark') }]} onChange={(v) => v !== theme && toggleTheme()} />
          <ScaleRow />
          <RestoreToggle />
          <ShellRow />
        </div>

        <LimitSettingsGroup />
        <CompactionGroup />
        <WindowGroup />
        <QuickKeyGroup />
        <VoiceSettingsGroup />
        <ComputerUseGroup />
    </Page>
  );
}
