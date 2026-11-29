// Settings that match the first run: engines, defaults for new sessions and permissions.
import { useCallback, useEffect, useState } from 'react';
import type { AgentInfo } from '@protocol/AgentInfo';
import type { RegistryAgent } from '@protocol/RegistryAgent';
import type { AgentType } from '@protocol/AgentType';
import type { AutoSettings } from '@protocol/AutoSettings';
import type { PermissionRule } from '@protocol/PermissionRule';
import { projectName } from '../lib/folder';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t } from '../i18n';
import { cx } from '../lib/format';
import { Choice, useModelOptions } from '../components/rows';
import { Icon, IconButton } from '../components/ui';
import { AgentTypeEditor, typeTargetLabel } from '../components/AgentTypeEditor';
import { AgentList, ModeList } from './Onboarding';
import { DelegationGroup } from './General';
import { Page } from './Settings';

/** An agent of your own: any command that speaks ACP. */
function CustomAgentForm({ onSaved }: { onSaved: () => void }) {
  const fail = useApp((s) => s.fail);
  const [name, setName] = useState('');
  const [command, setCommand] = useState('');
  const [busy, setBusy] = useState(false);
  const save = async () => {
    const [cmd, ...args] = command.trim().split(/\s+/);
    setBusy(true);
    try {
      await transport.request({ type: 'SaveCustomAgent', agent: { id: name.trim().toLowerCase().replace(/[^a-z0-9]+/g, '-'), name: name.trim(), command: cmd, args } });
      setName('');
      setCommand('');
      onSaved();
    } catch (error) {
      fail(error);
    }
    setBusy(false);
  };
  return (
    <div className="form">
      <div className="grid g2">
        <label className="field"><span className="label">{t('engines.customName')}</span><input className="input" value={name} placeholder={t('engines.customNameHint')} onChange={(e) => setName(e.target.value)} /></label>
        <label className="field"><span className="label">{t('engines.customCommand')}</span><input className="input mono" value={command} placeholder={t('engines.customCommandHint')} onChange={(e) => setCommand(e.target.value)} /></label>
      </div>
      <p className="xs t3">{t('engines.customNote')}</p>
      <div className="row"><span className="grow" /><button type="button" className="btn btn-secondary" disabled={busy || !name.trim() || !command.trim()} onClick={() => void save()}>{busy && <span className="spin" />}{t('engines.customAdd')}</button></div>
    </div>
  );
}

/** CLI agents on this computer, the registry and agents added by hand. */
export function Engines() {
  const project = useApp((s) => s.projectPath);
  const [agents, setAgents] = useState<AgentInfo[] | null>(null);
  const [registry, setRegistry] = useState<RegistryAgent[] | null>(null);
  const reload = useCallback(() => {
    transport.request({ type: 'DetectAgents' }).then((r) => setAgents(r.agents), () => setAgents([]));
  }, []);
  useEffect(() => {
    reload();
    transport.request({ type: 'GetAgentRegistry', refresh: false }).then((r) => setRegistry(r.registry.agents), () => setRegistry([]));
  }, [reload]);
  return (
    <Page title="settings.engines" note="engines.note" actions={<button type="button" className="btn btn-ghost btn-sm" onClick={reload}><Icon name="refresh" size="sm" />{t('setup.checkAgain')}</button>}>
      <div className="caps glist-h first">{t('setup.agents')}</div>
      <AgentList chosen={null} folder={project} agents={agents} registry={registry} reload={reload} />
      <div className="caps glist-h">{t('engines.custom')}</div>
      <CustomAgentForm onSaved={reload} />
    </Page>
  );
}

/** What new sessions, subsessions and subagents start with. */
export function Defaults() {
  const defaultModel = useApp((s) => s.defaultModel);
  const { setDefaultModel } = useApp.getState();
  const options = useModelOptions();
  const [types, setTypes] = useState<AgentType[] | null>(null);
  // `null` makes a new kind; a kind opens itself, read only when it is built in.
  const [editing, setEditing] = useState<AgentType | null | undefined>(undefined);
  const loadTypes = useCallback(() => {
    transport.request({ type: 'ListAgentTypes' }).then((r) => setTypes(r.types), () => setTypes((v) => v ?? []));
  }, []);
  useEffect(loadTypes, [loadTypes]);
  const current = defaultModel ? `${defaultModel.provider_id}|${defaultModel.model}` : '';
  return (
    <Page title="setup.defaults" note="defaults.note">
      <div className="caps glist-h first">{t('setup.newSessions')}</div>
      <div className="glist nest">
        <Choice
          icon="cpu"
          cat="k-acc"
          label={t('defaults.model')}
          note={t('defaults.modelNote')}
          value={current}
          options={[...(current && !options.some((o) => o.id === current) ? [{ id: current, label: defaultModel!.model }] : []), ...(options.length ? [] : [{ id: '', label: t('setup.runsOnNone') }]), ...options]}
          onChange={(v) => {
            const [provider, model] = v.split('|');
            if (model) setDefaultModel(provider, model);
          }}
        />
      </div>
      <DelegationGroup />
      {types && (
        <>
          <div className="caps glist-h">{t('defaults.types')}</div>
          <div className="glist nest">
            {types.map((a) => (
              <div key={a.name} className="gi type-row">
                <span className={cx('tool-ic', a.read_only ? 'k-sky' : 'k-plum')}><Icon name={a.read_only ? 'eye' : 'node'} /></span>
                <span className="gi-t">
                  <span className="row gap-1"><span className="med trunc">{a.name}</span>{a.read_only && <span className="badge sq">{t('defaults.readOnly')}</span>}{a.builtin && <span className="badge sq">{t('defaults.builtin')}</span>}</span>
                  <small className="trunc">{a.description}</small>
                </span>
                <span className="val">
                  <span className="xs trunc type-target">{typeTargetLabel(a.target)}</span>
                  <IconButton small label={a.builtin ? t('types.view') : t('types.edit')} icon={a.builtin ? 'eye' : 'pencil'} onClick={() => setEditing(a)} />
                </span>
              </div>
            ))}
          </div>
          <div className="row gap-3 glist-note type-foot">
            <p className="xs t3 grow">{t('defaults.typesNote')}</p>
            <button type="button" className="btn btn-secondary btn-sm" onClick={() => setEditing(null)}><Icon name="plus" size="sm" />{t('types.new')}</button>
          </div>
        </>
      )}
      {editing !== undefined && <AgentTypeEditor initial={editing} onClose={() => setEditing(undefined)} onSaved={loadTypes} />}
    </Page>
  );
}

/** Rules saved by Always allow, grouped by project, each removable. */
function Rules() {
  const fail = useApp((s) => s.fail);
  const [rules, setRules] = useState<PermissionRule[] | null>(null);
  const load = useCallback(() => {
    transport.request({ type: 'ListPermissionRules', project_path: null }).then((r) => setRules(r.rules), () => setRules([]));
  }, []);
  useEffect(load, [load]);
  if (rules === null) return null;
  const projects = [...new Set(rules.map((r) => r.project_path))];
  return (
    <>
      <div className="caps glist-h">{t('perm.rules')}</div>
      {projects.length ? projects.map((p) => (
        <div key={p}>
          <div className="xs t2 glist-note row gap-1"><Icon name="folder" size="sm" /><span className="med">{projectName(p)}</span><span className="t3 mono trunc">{p}</span></div>
          <div className="glist nest">
            {rules.filter((r) => r.project_path === p).map((r) => (
              <div key={r.rule} className="gi">
                <span className="tool-ic k-moss"><Icon name="check" /></span>
                <span className="gi-t"><span className="trunc rule-cmd">{r.rule}</span></span>
                <button type="button" className="btn btn-ghost btn-sm" onClick={() => void transport.request({ type: 'DeletePermissionRule', project_path: r.project_path, rule: r.rule }).then(load, fail)}>{t('perm.ruleRemove')}</button>
              </div>
            ))}
          </div>
        </div>
      )) : <p className="xs t3 glist-note">{t('perm.rulesNone')}</p>}
      <p className="xs t3 glist-note">{t('perm.rulesNote')}</p>
    </>
  );
}

/** The default permission mode, and the judge model Auto asks about unclear calls. */
export function Permissions() {
  const fail = useApp((s) => s.fail);
  const options = useModelOptions();
  const [auto, setAuto] = useState<AutoSettings | null>(null);
  useEffect(() => {
    transport.request({ type: 'GetAutoSettings' }).then((r) => setAuto(r.settings), () => undefined);
  }, []);
  const save = (v: string) => {
    const [judge_provider_id, judge_model] = v ? v.split('|') : [null, null];
    const next = { judge_provider_id, judge_model };
    setAuto(next);
    transport.request({ type: 'SetAutoSettings', settings: next }).catch(fail);
  };
  const judge = auto?.judge_provider_id && auto.judge_model ? `${auto.judge_provider_id}|${auto.judge_model}` : '';
  return (
    <Page title="perm.title" note="perm.note">
      <div className="caps glist-h first">{t('setup.permissions')}</div>
      <ModeList />
      <p className="xs t3 glist-note">{t('perm.modeNote')}</p>
      {auto && (
        <>
          <div className="caps glist-h">{t('mode.auto')}</div>
          <div className="glist nest">
            <Choice icon="shield" cat="k-moss" label={t('perm.judge')} note={t('perm.judgeNote')} value={judge} options={[{ id: '', label: t('perm.judgeNone') }, ...(judge && !options.some((o) => o.id === judge) ? [{ id: judge, label: auto.judge_model ?? '' }] : []), ...options]} onChange={save} />
          </div>
        </>
      )}
      <Rules />
    </Page>
  );
}
