// Command isolation: what the operating system lets the commands of an agent write to,
// for all projects or for the open one.
import { useEffect, useState } from 'react';
import type { SandboxSettings } from '@protocol/SandboxSettings';
import type { SandboxView } from '@protocol/SandboxView';
import { transport } from '../transport';
import { useActive, useApp } from '../state/store';
import { t, type Key } from '../i18n';
import { cx } from '../lib/format';
import { pickFolder, projectName } from '../lib/folder';
import { Icon } from '../components/ui';
import { Toggle } from '../components/rows';
import { Page } from './Settings';

const COVERAGE: Record<SandboxView['engines'][number]['coverage'], { badge: Key; note: Key; tone: string }> = {
  full: { badge: 'isolation.full', note: 'isolation.fullNote', tone: 'ok' },
  commands: { badge: 'isolation.commands', note: 'isolation.commandsNote', tone: 'ok' },
  refused: { badge: 'isolation.refused', note: 'isolation.refusedNote', tone: 'warn' },
};

export function IsolationPage() {
  const project = useApp((s) => s.projectPath);
  const engine = useActive((s) => s.summary.engine);
  const fail = useApp((s) => s.fail);
  const [own, setOwn] = useState(!!project);
  const [view, setView] = useState<SandboxView | null>(null);
  // A core on a server may be older than the isolation. Up to 0.1.68 it did not answer
  // commands it does not know.
  const [missing, setMissing] = useState(false);
  const project_path = own && project ? project : null;
  useEffect(() => {
    let live = true;
    transport.request({ type: 'GetSandbox', project_path }, { timeoutMs: 10_000 }).then((r) => live && setView(r.view), (e) => {
      if (!live) return;
      if (/unknown variant|did not acknowledge/.test(String(e))) setMissing(true);
      else fail(e);
    });
    return () => {
      live = false;
    };
  }, [project_path, fail]);

  /** `null`: the project follows the settings for all projects again. */
  const save = (settings: SandboxSettings | null) => {
    if (settings && view) setView({ ...view, settings });
    const read = () => transport.request({ type: 'GetSandbox', project_path }).then((r) => setView(r.view), fail);
    transport.request({ type: 'SetSandbox', project_path, settings }).then(read, (e) => {
      fail(e);
      void read();
    });
  };
  if (missing) return <Page title="isolation.title" note="isolation.note"><div className="alert warn"><Icon name="alert" /><span className="grow">{t('isolation.oldCore')}</span></div></Page>;
  if (!view) return <Page title="isolation.title" note="isolation.note"><div className="skel w55" /></Page>;

  const s = view.settings;
  // Without settings of its own the project shows the shared ones, which are changed elsewhere.
  const follows = !!project_path && !view.project_specific;
  const windows = view.method === 'low_integrity';
  const current = engine?.kind === 'agent' ? (engine.agent_id ?? undefined) : null;
  const known = view.engines.some((e) => e.agent_id === current);
  const add = async () => {
    const folder = await pickFolder(t('isolation.addFolder'));
    if (folder && !s.folders.includes(folder)) save({ ...s, folders: [...s.folders, folder] });
  };
  return (
    <Page title="isolation.title" note="isolation.note">
      {project && (
        <div className="row gap-2 iso-scope">
          <div className="seg" role="group" aria-label={t('isolation.scope')}>
            <button type="button" className={cx(!own && 'on')} aria-pressed={!own} onClick={() => setOwn(false)}>{t('isolation.everywhere')}</button>
            <button type="button" className={cx(own && 'on')} aria-pressed={own} onClick={() => setOwn(true)}><span className="trunc">{projectName(project)}</span></button>
          </div>
          <span className="grow" />
          {own && (follows
            ? <button type="button" className="btn btn-secondary btn-sm" onClick={() => save({ ...s })}>{t('isolation.setOwn')}</button>
            : <button type="button" className="btn btn-ghost btn-sm" onClick={() => save(null)}>{t('isolation.useShared')}</button>)}
        </div>
      )}
      {!view.method && (
        <div className="alert warn"><Icon name="alert" /><span className="grow">{t('isolation.unavailable')}{view.unavailable ? ` ${view.unavailable}` : ''}</span></div>
      )}
      {follows && <p className="xs t3 iso-follows">{t('isolation.follows')}</p>}
      <fieldset className={cx('iso-set', follows && 'is-off')} disabled={follows} inert={follows}>
        <div className="glist nest">
          <Toggle icon="shield" cat="k-moss" label={t('isolation.enable')} note={t('isolation.enableNote')} on={s.enabled} onChange={(enabled) => (enabled && !view.method ? undefined : save({ ...s, enabled }))} />
          {view.network ? (
            <Toggle icon="globe" cat="k-sky" label={t('isolation.network')} note={t('isolation.networkNote')} on={s.block_network} onChange={(block_network) => save({ ...s, block_network })} />
          ) : (
            <div className="gi"><span className="tool-ic k-sky"><Icon name="globe" /></span><span className="gi-t"><span className="trunc">{t('isolation.network')}</span><small>{t('isolation.networkNo')}</small></span><span className="badge">{t('general.unsupported')}</span></div>
          )}
        </div>
        <div className="caps glist-h">{t('isolation.folders')}</div>
        <div className="glist nest">
          {s.folders.map((folder) => (
            <div key={folder} className="gi">
              <span className="tool-ic k-sea"><Icon name="folder" /></span>
              <span className="gi-t"><span className="mono trunc" data-tip={folder}>{folder}</span></span>
              <button type="button" className="xbtn" aria-label={t('isolation.removeFolder', { path: folder })} data-tip={t('isolation.removeFolder', { path: folder })} onClick={() => save({ ...s, folders: s.folders.filter((f) => f !== folder) })}><Icon name="x" /></button>
            </div>
          ))}
          <div className="gi">
            <span className="tool-ic k-acc"><Icon name="plus" /></span>
            <span className="gi-t"><span className="trunc">{t('isolation.addFolder')}</span><small>{t(windows ? 'isolation.foldersWindows' : 'isolation.foldersNote')}</small></span>
            <button type="button" className="btn btn-secondary btn-sm" onClick={() => void add()}>{t('isolation.choose')}</button>
          </div>
        </div>
      </fieldset>
      {view.method && <div className="caps glist-h">{t('isolation.covers')}</div>}
      {view.method && <div className="glist nest">
        {view.engines.map((e) => {
          const c = COVERAGE[e.coverage];
          // Neither Henia's own row nor the one for all other agents has an agent's id.
          const here = engine && (current === null || !known ? !e.agent_id && !!e.name === (current === null) : e.agent_id === current);
          return (
            <div key={e.name ?? 'other'} className="gi">
              <span className="tool-ic k-plum"><Icon name="node" /></span>
              <span className="gi-t">
                <span className="trunc">{e.name ?? t('isolation.others')}{here ? ` · ${t('isolation.thisSession')}` : ''}</span>
                <small>{t(c.note)}</small>
                {view.network && !e.network && <small>{t('isolation.agentNetwork')}</small>}
              </span>
              <span className={cx('badge', c.tone)}>{t(c.badge)}</span>
            </div>
          );
        })}
      </div>}
      {view.method && <p className="xs t3 glist-note">{t('isolation.not')}</p>}
      {windows && <p className="xs t3 glist-note">{t('isolation.windows')}</p>}
      {windows && <p className="xs t3 glist-note">{t('isolation.windowsRun')}</p>}
      {(view.method === 'landlock' || view.method === 'bubblewrap') && <p className="xs t3 glist-note">{t('isolation.linux')}</p>}
    </Page>
  );
}
