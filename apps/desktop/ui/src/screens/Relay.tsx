// Settings, Limits and roles: the limits panel, the relay between engines, the roles of
// plan, code and review, and the money settings.
import { useEffect, useState } from 'react';
import type { EngineSettings } from '@protocol/EngineSettings';
import type { Roles } from '@protocol/Roles';
import type { RunTarget } from '@protocol/RunTarget';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t } from '../i18n';
import { allChoices, targetKey, type Choice as Engine } from '../lib/engines';
import { Choice, Toggle } from '../components/rows';
import { Icon, IconButton, Menu } from '../components/ui';
import { LimitsBody } from '../components/Money';
import { BudgetRules } from '../components/Budget';
import { Page } from './Settings';
import { resetEstimateSetting } from '../components/Composer';

type RoleName = 'plan' | 'code' | 'review';
const ROLES: { name: RoleName; icon: string; cat: string }[] = [
  { name: 'plan', icon: 'list', cat: 'k-sky' },
  { name: 'code', icon: 'pencil', cat: 'k-clay' },
  { name: 'review', icon: 'eye', cat: 'k-plum' },
];

export function Relay() {
  const fail = useApp((s) => s.fail);
  const project = useApp((s) => s.projectPath);
  const [settings, setSettings] = useState<EngineSettings | null>(null);
  const [roles, setRoles] = useState<Roles>({});
  const [own, setOwn] = useState(false);
  const [engines, setEngines] = useState<Engine[]>([]);
  useEffect(() => {
    transport.request({ type: 'GetEngineSettings' }).then((r) => setSettings(r.settings), () => undefined);
    void allChoices().then(setEngines, () => undefined);
  }, []);
  useEffect(() => {
    transport.request({ type: 'GetRoles', project_path: project }).then((r) => { setRoles(r.roles); setOwn(r.own); }, () => undefined);
  }, [project]);
  const save = (next: EngineSettings) => {
    setSettings(next);
    resetEstimateSetting();
    transport.request({ type: 'SetEngineSettings', settings: next }).catch(fail);
  };
  const saveRoles = (next: Roles, forProject = own) => {
    setRoles(next);
    setOwn(forProject);
    transport.request({ type: 'SetRoles', project_path: forProject ? project : null, roles: next }).catch(fail);
  };
  const label = (target: RunTarget) => engines.find((e) => targetKey(e.target) === targetKey(target))?.label ?? targetKey(target);
  const order = settings?.relay_order ?? [];
  const missing = engines.filter((e) => !order.some((o) => targetKey(o) === targetKey(e.target)));
  const options = [{ id: '', label: t('role.own') }, ...engines.map((e) => ({ id: targetKey(e.target), label: e.label }))];
  const cheapOptions = [{ id: '', label: t('engines.cheapOff') }, ...engines.filter((e) => e.target.kind === 'henia').map((e) => ({ id: e.target.kind === 'henia' ? e.target.model : '', label: e.label }))];
  const move = (i: number) => {
    if (!settings || i === 0) return;
    const next = [...order];
    [next[i - 1], next[i]] = [next[i], next[i - 1]];
    save({ ...settings, relay_order: next });
  };
  return (
    <Page title="settings.relay" note="engines.relayNote">
      <div className="caps glist-h">{t('limits.panelTitle')}</div>
      <LimitsBody />
      {settings && (
        <>
          <div className="caps glist-h">{t('engines.title')}</div>
          <div className="glist nest">
            <Toggle icon="node" cat="k-acc" label={t('engines.auto')} note={t('engines.autoNote')} on={settings.relay_auto} onChange={(relay_auto) => save({ ...settings, relay_auto })} />
            <div className="gi">
              <span className="tool-ic k-sea"><Icon name="list" /></span>
              <span className="gi-t"><span className="trunc">{t('engines.order')}</span><small>{t('engines.orderNote')}</small></span>
              <Menu
                trigger={(p) => (
                  <button type="button" className="btn btn-ghost btn-sm" disabled={missing.length === 0} {...p}>
                    <Icon name="plus" size="sm" />{t('engines.add')}
                  </button>
                )}
              >
                {(close) =>
                  missing.map((e) => (
                    <button key={targetKey(e.target)} type="button" role="menuitem" className="mi" onClick={() => { close(); save({ ...settings, relay_order: [...order, e.target] }); }}>
                      <Icon name={e.target.kind === 'agent' ? 'term' : 'cpu'} size="sm" /><span className="trunc">{e.label}</span>
                    </button>
                  ))
                }
              </Menu>
            </div>
            {order.length === 0 ? (
              <div className="gi"><span className="gi-t"><small>{t('engines.empty')}</small></span></div>
            ) : (
              order.map((target, i) => (
                <div key={targetKey(target)} className="gi relay-row">
                  <span className="badge">{i + 1}</span>
                  <span className="gi-t"><span className="trunc">{label(target)}</span></span>
                  <IconButton small label={t('engines.up', { name: label(target) })} icon="up" disabled={i === 0} onClick={() => move(i)} />
                  <IconButton small label={t('engines.remove', { name: label(target) })} icon="x" onClick={() => save({ ...settings, relay_order: order.filter((_, j) => j !== i) })} />
                </div>
              ))
            )}
          </div>
        </>
      )}
      <div className="caps glist-h">{t('budget.globalTitle')}</div>
      <p className="xs t3 bud-gnote">{t('budget.globalNote')}</p>
      <BudgetRules />
      <div className="caps glist-h">{t('role.title')}</div>
      <div className="glist nest roles-list">
        {ROLES.map((r) => (
          <Choice
            key={r.name}
            icon={r.icon}
            cat={r.cat}
            label={t(`role.${r.name}`)}
            note={t(`role.${r.name}Note`)}
            value={roles[r.name] ? targetKey(roles[r.name]!) : ''}
            options={options}
            onChange={(v) => saveRoles({ ...roles, [r.name]: engines.find((e) => targetKey(e.target) === v)?.target ?? null })}
          />
        ))}
        {project && <Toggle icon="folder" cat="k-sea" label={t('role.project')} note={t('role.projectNote')} on={own} onChange={(on) => saveRoles(roles, on)} />}
        {settings && <Toggle icon="eye" cat="k-plum" label={t('engines.review')} note={t('engines.reviewNote')} on={settings.auto_review} onChange={(auto_review) => save({ ...settings, auto_review })} />}
      </div>
      {settings && (
        <>
          <div className="caps glist-h">{t('engines.money')}</div>
          <div className="glist nest">
            <Toggle icon="chart" cat="k-sky" label={t('engines.estimate')} note={t('engines.estimateNote')} on={settings.show_estimate} onChange={(show_estimate) => save({ ...settings, show_estimate })} />
            <Choice icon="cpu" cat="k-clay" label={t('engines.cheap')} note={t('engines.cheapNote')} value={settings.cheap_model ?? ''} options={cheapOptions} onChange={(v) => save({ ...settings, cheap_model: v || null })} />
          </div>
        </>
      )}
    </Page>
  );
}
