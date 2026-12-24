// A Linux server of the user's own, reached through the system's ssh: choosing and checking
// the host, putting Henia there, folders to work in, updating, stopping and removing it.
import { useCallback, useEffect, useState } from 'react';
import type { Space } from '@protocol/Space';
import type { SshAction } from '@protocol/SshAction';
import type { SshCheck } from '@protocol/SshCheck';
import type { SshProblem } from '@protocol/SshProblem';
import type { SshServer } from '@protocol/SshServer';
import { t } from '../i18n';
import { transport } from '../transport';
import { useSpaces } from '../state/spaces';
import { PickMenu } from './PickMenu';
import { reconnectSpace } from './SpaceRuntime';
import { CopyButton, Icon, IconButton, Modal } from './ui';

export const SSH = 'ssh';
/** The same in every language, as they would be typed. */
const EXAMPLE = { host: 'my-server', folder: '~/projects/shop' };
export const sshHost = (space: Space) => space.url.replace(/^ssh:\/\//, '');
const said = (e: unknown) => (e instanceof Error ? e.message : String(e));
const look = async (host: string) => (await transport.request({ type: 'CheckSshHost', host })).check;

/** What the user can run themselves for a problem. */
const COMMAND: Partial<Record<SshProblem, (host: string) => string>> = {
  unknown_key: (host) => `ssh ${host}`,
  changed_key: (host) => `ssh -v ${host}`,
  auth: (host) => `ssh ${host}`,
};

/** What was found out about a server: ready, or what is in the way and what to do. */
export function SshCheckView({ check }: { check: SshCheck }) {
  const p = check.problem;
  if (!p) {
    const facts = [check.system, check.free_mb != null && t('ssh.free', { gb: Math.floor(check.free_mb / 1024) }), check.installed && t('ssh.installed', { version: check.installed })];
    return (
      <div className="alert ok" role="status">
        <Icon name="check" />
        <div className="grow"><b>{t('ssh.ready')}</b><p>{facts.filter(Boolean).join(' · ')}</p></div>
      </div>
    );
  }
  const command = COMMAND[p]?.(check.host);
  const bad = p === 'changed_key';
  return (
    <div className={`alert ${bad ? 'bad' : 'warn'}`} role="alert">
      <Icon name={bad ? 'shield' : 'alert'} />
      <div className="grow ssh-why">
        <b>{t(`ssh.problem.${p}`)}</b>
        <p>{t(`ssh.problem.${p}Text`)}</p>
        {check.fingerprint && <div className="pr-cmd"><code className="mono" dir="ltr">{check.fingerprint}</code><CopyButton text={check.fingerprint} /></div>}
        {command && <div className="pr-cmd"><code className="mono" dir="ltr">{command}</code><CopyButton text={command} /></div>}
        {check.detail && <p className="xs mono" dir="ltr">{check.detail}</p>}
      </div>
    </div>
  );
}

/** The fields of a new server. It can be added once the look at it found nothing in the way. */
export function SshNew({ onReady }: { onReady: (host: string | null) => void }) {
  const [hosts, setHosts] = useState<string[] | null>(null);
  const [host, setHost] = useState('');
  const [check, setCheck] = useState<SshCheck | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  useEffect(() => {
    let live = true;
    transport.request({ type: 'ListSshHosts' }).then((r) => live && setHosts(r.hosts), () => live && setHosts([]));
    return () => { live = false; };
  }, []);
  const change = (value: string) => { setHost(value); setCheck(null); setError(''); onReady(null); };
  const run = async (name: string) => {
    setBusy(true); setError('');
    try {
      const found = await look(name);
      setCheck(found);
      onReady(found.problem ? null : name);
    } catch (e) { setError(said(e)); } finally { setBusy(false); }
  };
  return (
    <>
      <p className="xs t3">{t('ssh.note')}</p>
      <div className="field">
        <label className="label" htmlFor="ssh-host">{t('ssh.host')}</label>
        <div className="ssh-host">
          <input id="ssh-host" className="input" dir="ltr" value={host} disabled={busy} maxLength={300} autoCapitalize="none" autoCorrect="off" spellCheck={false} placeholder={EXAMPLE.host} onChange={(e) => change(e.target.value)} onKeyDown={(e) => { if (e.key === 'Enter' && host.trim() && !busy) { e.preventDefault(); void run(host.trim()); } }} />
          {!!hosts?.length && (
            <PickMenu
              side="bottom"
              title={t('ssh.fromSettings')}
              empty={t('ssh.noHosts')}
              items={hosts.map((h) => ({ id: h, label: h, icon: 'term' }))}
              onPick={(item) => { change(item.id); void run(item.id); }}
              trigger={(p) => <button type="button" className="btn btn-secondary" disabled={busy} {...p}><Icon name="down" size="sm" />{t('ssh.pick')}</button>}
            />
          )}
          <button type="button" className="btn btn-secondary" disabled={busy || !host.trim()} onClick={() => void run(host.trim())}>{busy && <span className="spin" />}{t('ssh.check')}</button>
        </div>
        <span className="hint">{hosts?.length === 0 ? t('ssh.noHosts') : t('ssh.hostHint')}</span>
      </div>
      {error && <p role="alert">{error}</p>}
      {check && <SshCheckView check={check} />}
    </>
  );
}

type Busy = SshAction['type'] | 'connect' | 'forget' | null;

/** The connection of a server that was added. */
export function SshDialog({ space, onClose, rules }: { space: Space; onClose: () => void; rules: React.ReactNode }) {
  const [server, setServer] = useState<SshServer | null>(null);
  const [check, setCheck] = useState<SshCheck | null>(null);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState<Busy>('look');
  const [path, setPath] = useState('');
  const [asks, setAsks] = useState<'update' | 'stop' | null>(null);
  const host = sshHost(space);

  const failed = useCallback(async (e: unknown) => {
    // The look says what is wrong with the way to the server, when that is it.
    const found = await look(host).catch(() => null);
    if (found?.problem) setCheck(found);
    else setError(said(e));
  }, [host]);

  const act = useCallback(async (action: SshAction) => {
    setBusy(action.type); setError(''); setCheck(null); setAsks(null);
    try {
      const got = await transport.request({ type: 'SshServer', space_id: space.id, action });
      if (action.type !== 'drop_project') setServer(got.server);
      useSpaces.getState().replace(got.space);
      return got.server;
    } catch (e) { await failed(e); return null; } finally { setBusy(null); }
  }, [space.id, failed]);

  useEffect(() => { queueMicrotask(() => void act({ type: 'look' })); }, [act]);

  const connect = async () => {
    setBusy('connect'); setError(''); setCheck(null);
    try {
      const { space: saved } = await transport.request({ type: 'ConnectSpaceRuntime', space_id: space.id, url: '', token: '' });
      useSpaces.getState().replace(saved); reconnectSpace(space.id); onClose();
    } catch (e) { await failed(e); } finally { setBusy(null); }
  };
  /** Someone's turn goes on: the same again only after a second, explicit press. */
  const careful = async (type: 'update' | 'stop', force: boolean) => {
    const got = await act({ type, force });
    if (got?.busy && !force) setAsks(type);
  };
  const forget = async () => {
    if (!window.confirm(t('space.removeConfirm'))) return;
    setBusy('forget');
    try {
      await transport.request({ type: 'DeleteSpace', space_id: space.id });
      if (useSpaces.getState().activeId === space.id) useSpaces.getState().select(null);
      useSpaces.setState((s) => ({ profiles: s.profiles.filter((p) => p.id !== space.id) }));
      onClose();
    } catch (e) { setError(said(e)); setBusy(null); }
  };

  const there = server?.installed ?? null;
  const old = !!there && there !== server!.offered;
  const removal = server?.removal;
  const free = (server?.found ?? []).filter((p) => !space.projects.some((x) => x.path === p));
  const spin = (x: Busy) => busy === x && <span className="spin" />;
  const state = !server ? t('ssh.looking') : !there ? t('ssh.notInstalled') : [t('ssh.installed', { version: there }), t(server.busy ? 'ssh.working' : server.running ? 'ssh.running' : 'ssh.stopped')].join(' · ');
  return (
    <Modal className="ssh-modal" title={space.name} onClose={onClose}>
      <div className="stack ssh">
        <div className="ssh-state" role="status">
          <span className="tool-ic k-sea"><Icon name="term" /></span>
          <span className="task-m"><span className="trunc med mono" dir="ltr">{host}</span><small className="trunc">{check || error ? t('ssh.noAnswer') : state}</small></span>
          <IconButton small label={t('ssh.check')} icon="refresh" disabled={!!busy} onClick={() => void act({ type: 'look' })} />
        </div>
        {check && <SshCheckView check={check} />}
        {error && <div className="alert bad" role="alert"><Icon name="alert" /><p className="grow">{error}</p></div>}

        {server && !there && (
          <section className="stack">
            <p className="xs t3">{t('ssh.installNote')}</p>
            <button type="button" className="btn btn-primary" disabled={!!busy} onClick={() => void act({ type: 'install' })}>{spin('install')}{t(busy === 'install' ? 'ssh.installing' : 'ssh.install')}</button>
          </section>
        )}

        {there && (
          <>
            <section className="stack">
              <h4>{t('ssh.folders')}</h4>
              {space.projects.length > 0 ? (
                <ul className="ssh-list">
                  {space.projects.map((p) => (
                    <li key={p.path}><Icon name="folder" size="sm" /><span className="trunc mono" dir="ltr">{p.path}</span><IconButton small label={t('ssh.dropFolder')} icon="x" disabled={!!busy} onClick={() => void act({ type: 'drop_project', path: p.path })} /></li>
                  ))}
                </ul>
              ) : <p className="xs t3">{t('ssh.noFolders')}</p>}
              <div className="ssh-host">
                <input className="input" dir="ltr" value={path} disabled={!!busy} maxLength={4000} aria-label={t('ssh.folder')} placeholder={EXAMPLE.folder} onChange={(e) => setPath(e.target.value)} />
                {free.length > 0 && (
                  <PickMenu side="bottom" title={t('ssh.found')} empty={t('ssh.noFolders')} items={free.map((p) => ({ id: p, label: p, icon: 'folder' }))} onPick={(item) => void act({ type: 'add_project', path: item.id })}
                    trigger={(p) => <button type="button" className="btn btn-secondary" disabled={!!busy} {...p}><Icon name="down" size="sm" />{t('ssh.found')}</button>} />
                )}
                <button type="button" className="btn btn-secondary" disabled={!!busy || !path.trim()} onClick={() => void act({ type: 'add_project', path: path.trim() }).then((ok) => ok && setPath(''))}>{spin('add_project')}{t('ssh.addFolder')}</button>
              </div>
            </section>

            <div className="ssh-acts">
              <button type="button" className="btn btn-primary" disabled={!!busy || !space.projects.length} onClick={() => void connect()}>{spin('connect')}{t(busy === 'connect' ? 'ssh.connecting' : 'ssh.open')}</button>
              {old && <button type="button" className="btn btn-secondary" disabled={!!busy} onClick={() => void careful('update', false)}>{spin('update')}{t(busy === 'update' ? 'ssh.updating' : 'ssh.update', { version: server!.offered })}</button>}
              {server!.running && <button type="button" className="btn btn-ghost" disabled={!!busy} onClick={() => void careful('stop', false)}>{spin('stop')}{t('ssh.stop')}</button>}
            </div>
            {asks && (
              <div className="alert warn" role="alert">
                <Icon name="alert" />
                <div className="grow"><b>{t('ssh.busyTitle')}</b><p>{t('ssh.busyText')}</p>
                  <div className="acts">
                    <button type="button" className="btn btn-danger btn-sm" onClick={() => void careful(asks, true)}>{t(asks === 'stop' ? 'ssh.stopAnyway' : 'ssh.updateAnyway')}</button>
                    <button type="button" className="btn btn-ghost btn-sm" onClick={() => setAsks(null)}>{t('common.cancel')}</button>
                  </div>
                </div>
              </div>
            )}
            <p className="xs t3">{t('ssh.keepsWorking')}</p>
          </>
        )}

        {rules}

        <section className="stack ssh-end">
          {there && !removal && <button type="button" className="btn btn-ghost btn-sm" disabled={!!busy} onClick={() => void act({ type: 'preview' })}>{spin('preview')}<Icon name="trash" size="sm" />{t('ssh.remove')}</button>}
          {there && removal && (
            <div className="alert bad" role="alert">
              <Icon name="trash" />
              <div className="grow ssh-why">
                <b>{t('ssh.removeTitle')}</b>
                <p className="mono" dir="ltr">{removal.path}</p>
                <p>{[t('ssh.removeSize', { mb: removal.size_mb }), t('ssh.removeSessions', { count: removal.sessions }), removal.copies > 0 && t('ssh.removeCopies', { count: removal.copies })].filter(Boolean).join(' · ')}</p>
                <p>{t('ssh.removeText')}</p>
                {server!.busy && <p>{t('ssh.busyText')}</p>}
                <div className="acts">
                  <button type="button" className="btn btn-danger btn-sm" disabled={!!busy} onClick={() => void act({ type: 'remove' })}>{spin('remove')}{t('ssh.removeYes')}</button>
                  <button type="button" className="btn btn-ghost btn-sm" disabled={!!busy} onClick={() => setServer({ ...server!, removal: null })}>{t('common.cancel')}</button>
                </div>
              </div>
            </div>
          )}
          <button type="button" className="btn btn-ghost btn-sm" data-tip={t('ssh.forgetHint')} disabled={!!busy} onClick={() => void forget()}><Icon name="x" size="sm" />{t('ssh.forget')}</button>
        </section>
      </div>
    </Modal>
  );
}
