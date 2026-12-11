// Settings > Processes: what Henia runs right now, with memory, and a way to stop it; and,
// at startup, what an earlier run left behind.
import { useEffect, useState } from 'react';
import type { OrphanProcess, ProcessInfo, ProcessKind } from '../protocol/types';
import type { SystemLoad } from '@protocol/SystemLoad';
import { transport } from '../transport';
import { useApp } from '../state/store';
import { t, type Key } from '../i18n';
import { fmtNumber } from '../i18n';
import { Icon, Modal } from '../components/ui';
import { Page } from './Settings';
import { fmtMemory } from '../lib/memorySize';

export { fmtMemory };

const KIND: Record<ProcessKind, { icon: string; cat: string; label: Key }> = {
  browser: { icon: 'globe', cat: 'k-sky', label: 'proc.kind.browser' },
  agent: { icon: 'term', cat: 'k-acc', label: 'proc.kind.agent' },
  mcp: { icon: 'plug', cat: 'k-plum', label: 'proc.kind.mcp' },
  terminal: { icon: 'term', cat: 'k-moss', label: 'proc.kind.terminal' },
  command: { icon: 'play', cat: 'k-clay', label: 'proc.kind.command' },
  other: { icon: 'cpu', cat: 'k-sea', label: 'proc.kind.other' },
};

const fail = (e: unknown) => useApp.getState().fail(e);
const PROCESS_TIMEOUT = { timeoutMs: 30_000 };

/** The list refreshes every two seconds while the page is open, never otherwise. */
export function Processes() {
  const [list, setList] = useState<ProcessInfo[] | null>(null);
  const [orphans, setOrphans] = useState<OrphanProcess[]>([]);
  const [stopping, setStopping] = useState<number | null>(null);
  const [load, setLoad] = useState<SystemLoad | null>(null);
  const [readError, setReadError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    let timer: ReturnType<typeof setTimeout>;
    const tick = () => transport.request({ type: 'ListProcesses' }, PROCESS_TIMEOUT).then((r) => {
      if (!live) return;
      setList(r.processes);
      setLoad(r.system_load ?? null);
      setReadError(null);
    }, (error: unknown) => live && setReadError(String(error))).finally(() => {
      if (live) timer = setTimeout(tick, 2000);
    });
    void tick();
    transport.request({ type: 'ListOrphanProcesses' }, PROCESS_TIMEOUT).then((r) => live && setOrphans(r.processes), () => undefined);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  }, []);
  const stop = async (pid: number) => {
    setStopping(pid);
    try {
      setList((await transport.request({ type: 'StopProcess', pid }, PROCESS_TIMEOUT)).processes);
    } catch (e) {
      fail(e);
    }
    setStopping(null);
  };
  const summaries = useApp((s) => s.summaries);
  const [cleaning, setCleaning] = useState<string | null>(null);
  const clean = async (session_id: string) => {
    setCleaning(session_id);
    try {
      setList((await transport.request({ type: 'CleanSessionFootprint', session_id }, PROCESS_TIMEOUT)).processes);
    } catch (e) {
      fail(e);
    }
    setCleaning(null);
  };
  const name = (id: string) => {
    const found = summaries.find((s) => s.id === id);
    return found ? found.title || t('cmd.untitled') : t('proc.goneSession');
  };
  // Henia's own programs first, then what each session started.
  const groups = [...(list ?? []).reduce((all, p) => all.set(p.session_id ?? '', [...(all.get(p.session_id ?? '') ?? []), p]), new Map<string, ProcessInfo[]>())]
    .sort(([a], [b]) => Number(a !== '') - Number(b !== ''));
  const total = (list ?? []).reduce((a, p) => a + p.memory_bytes, 0);
  return (
    <Page title="proc.title" note="proc.note">
      {load && <section aria-label={t('proc.systemLoad')}>
        <p className="xs t2">{load.total_memory_bytes > 0
          ? <>{t('proc.systemCpu', { percent: fmtNumber(Math.round(load.cpu_percent)) })} · {t('proc.systemMemory', { available: fmtMemory(load.available_memory_bytes), total: fmtMemory(load.total_memory_bytes) })}</>
          : t('proc.systemUnknown')}</p>
        {load.total_memory_bytes > 0 && load.admission_reason && <p className="xs t3" role="status">{t('proc.systemBusy')}</p>}
      </section>}
      {readError && <p className="alert bad" role="alert">{readError}</p>}
      {orphans.length > 0 && <OrphanList processes={orphans} onDone={setOrphans} />}
      {list === null ? (
        <p className="row gap-1 t3"><span className="spin" />{t('setup.looking')}</p>
      ) : list.length === 0 ? (
        <div className="empty nest set-empty"><span className="ic"><Icon name="cpu" /></span><b>{t('proc.none')}</b><p>{t('proc.noneText')}</p></div>
      ) : (
        <>
          <p className="xs t2">{t('proc.total', { count: list.length, memory: fmtMemory(total) })}</p>
          {groups.map(([session, rows]) => (
            <section key={session} aria-label={session ? name(session) : t('proc.title')}>
              {session && (
                <div className="proc-session">
                  <span className="grow trunc sm" dir="auto">{t('proc.session', { name: name(session) })}</span>
                  <button type="button" className="btn btn-secondary btn-sm" disabled={cleaning !== null} onClick={() => void clean(session)}>
                    {cleaning === session && <span className="spin" />}{t('proc.cleanSession')}
                  </button>
                </div>
              )}
              <div className="glist proc-list" role="table" aria-label={session ? name(session) : t('proc.title')}>
                {rows.map((p) => (
                  <div key={p.pid} className="gi" role="row">
                    <span className={`tool-ic ${KIND[p.kind].cat}`}><Icon name={KIND[p.kind].icon} /></span>
                    <span className="gi-t" role="cell">
                      <span className="trunc">{p.label}</span>
                      <small>{t(KIND[p.kind].label)} · {t('proc.pid', { pid: String(p.pid) })}{p.processes > 1 ? ` · ${t('proc.children', { count: p.processes - 1 })}` : ''}{p.ports?.length ? ` · ${t('proc.ports', { ports: p.ports.join(', ') })}` : ''}</small>
                    </span>
                    <span className="val" role="cell">
                      <span className="tnum sm">{fmtMemory(p.memory_bytes)}</span>
                      <button type="button" className="btn btn-ghost btn-sm" disabled={stopping === p.pid} onClick={() => void stop(p.pid)}>
                        {stopping === p.pid ? <span className="spin" /> : <Icon name="stop" size="sm" />}{t('proc.stop')}
                      </button>
                    </span>
                  </div>
                ))}
              </div>
            </section>
          ))}
        </>
      )}
    </Page>
  );
}

function OrphanList({ processes, onDone }: { processes: OrphanProcess[]; onDone: (left: OrphanProcess[]) => void }) {
  const [busy, setBusy] = useState(false);
  const stopAll = async () => {
    setBusy(true);
    try {
      onDone((await transport.request({ type: 'StopOrphanProcesses' }, PROCESS_TIMEOUT)).processes);
    } catch (e) {
      fail(e);
    }
    setBusy(false);
  };
  const memory = processes.reduce((a, p) => a + p.memory_bytes, 0);
  return (
    <div className="alert warn proc-orphans" role="status">
      <Icon name="alert" size="sm" />
      <span className="grow">{t('proc.orphans', { count: processes.length, memory: fmtMemory(memory) })}</span>
      <button type="button" className="btn btn-secondary btn-sm" disabled={busy} onClick={() => void stopAll()}>{busy && <span className="spin" />}{t('proc.stopOrphans')}</button>
    </div>
  );
}

/** At startup: processes an earlier run left behind. Asks once; nothing stops unasked. */
export function OrphanProcesses() {
  const [found, setFound] = useState<OrphanProcess[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  useEffect(() => {
    let live = true;
    transport.request({ type: 'ListOrphanProcesses' }, PROCESS_TIMEOUT).then((r) => live && setFound(r.processes), () => undefined);
    return () => {
      live = false;
    };
  }, []);
  if (!found.length) return null;
  const close = () => setFound([]);
  const stopAll = async () => {
    setBusy(true);
    setError(null);
    try {
      setFound((await transport.request({ type: 'StopOrphanProcesses' }, PROCESS_TIMEOUT)).processes);
    } catch (e) {
      setError(String(e));
    }
    setBusy(false);
  };
  const memory = found.reduce((a, p) => a + p.memory_bytes, 0);
  return (
    <Modal
      title={t('proc.orphansTitle')}
      onClose={close}
      footer={
        <>
          <button type="button" className="btn btn-ghost btn-sm" onClick={close}>{t('proc.keep')}</button>
          <button type="button" className="btn btn-primary btn-sm" disabled={busy} onClick={() => void stopAll()}>{busy && <span className="spin" />}{t('proc.stopOrphans')}</button>
        </>
      }
    >
      <div className="stack">
        {error && <p className="alert bad" role="alert">{error}</p>}
        <p className="sm">{t('proc.orphans', { count: found.length, memory: fmtMemory(memory) })}</p>
        <ul className="proc-orphan-list xs t2 mono">
          {found.slice(0, 8).map((p) => <li key={p.pid}>{p.name} · {t('proc.pid', { pid: String(p.pid) })} · {fmtMemory(p.memory_bytes)}</li>)}
          {found.length > 8 && <li>{t('proc.more', { count: found.length - 8 })}</li>}
        </ul>
        <p className="xs t3">{t('proc.orphansNote')}</p>
      </div>
    </Modal>
  );
}
