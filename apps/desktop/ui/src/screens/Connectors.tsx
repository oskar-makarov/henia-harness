// Connectors: MCP servers the agent can use, added by hand or imported, with their tools,
// resources and prompts, sign-in and errors.
import { useCallback, useEffect, useState } from 'react';
import type { McpServer } from '@protocol/McpServer';
import type { McpServerInput } from '@protocol/McpServerInput';
import type { McpTransport } from '@protocol/McpTransport';
import type { McpTool } from '@protocol/McpTool';
import type { McpResource } from '@protocol/McpResource';
import type { McpPrompt } from '@protocol/McpPrompt';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t, type Key } from '../i18n';
import { cx } from '../lib/format';
import { shell } from '../lib/shell';
import { Icon, IconButton } from '../components/ui';
import { isMemoryServer } from '../lib/memory';
import { onCard } from '../lib/card';
import { McpCatalog, useCatalog } from '../components/McpCatalog';
import { CATALOG } from '../lib/mcpCatalog';
import { McpStatusBadge } from '../components/McpStatus';
import { ServerIcon } from '../components/McpIcon';

export { McpStatusBadge };


export const where = (tr: McpTransport) => (tr.type === 'stdio' ? [tr.command, ...tr.args].join(' ') : tr.url);

/** Opens the provider sign-in of a server in the browser. */
async function signIn(id: string) {
  const { url } = await transport.request({ type: 'McpLogin', server_id: id });
  if (shell) await shell.openUrl(url);
  else window.open(url, '_blank', 'noopener');
}

// ---------- Add and edit ----------

type Secret = { name: string; value: string; stored: boolean };
type Draft = { id: string | null; name: string; enabled: boolean; kind: McpTransport['type']; command: string; args: string; cwd: string; url: string; secrets: Secret[] };

const EMPTY: Draft = { id: null, name: '', enabled: true, kind: 'stdio', command: '', args: '', cwd: '', url: '', secrets: [] };

/** Catalog servers that need no answers fill the form; nothing runs until Save. The catalog has the rest. */
const PRESETS: { name: string; draft: Partial<Draft> }[] = CATALOG.filter((s) => s.status === 'active' && !s.fields.length && ['filesystem', 'github', 'playwright', 'fetch', 'linear', 'notion'].includes(s.id)).map((s) => ({
  name: s.name,
  draft: { name: s.id, kind: s.transport, command: s.command ?? '', args: (s.args ?? []).join(' '), url: s.url ?? '', secrets: s.secrets.map((x) => ({ name: x.name, value: '', stored: false })) },
}));

function draftOf(s: McpServer): Draft {
  const tr = s.transport;
  return {
    id: s.id,
    name: s.name,
    enabled: s.enabled,
    kind: tr.type,
    command: tr.type === 'stdio' ? tr.command : '',
    args: tr.type === 'stdio' ? tr.args.join(' ') : '',
    cwd: tr.type === 'stdio' ? (tr.cwd ?? '') : '',
    url: tr.type === 'stdio' ? '' : tr.url,
    secrets: s.secret_names.map((name) => ({ name, value: '', stored: true })),
  };
}

function inputOf(d: Draft): McpServerInput {
  const tr: McpTransport = d.kind === 'stdio' ? { type: 'stdio', command: d.command.trim(), args: d.args.trim() ? d.args.trim().split(/\s+/) : [], cwd: d.cwd.trim() || null } : { type: d.kind, url: d.url.trim() };
  return { id: d.id, name: d.name.trim(), enabled: d.enabled, transport: tr, secrets: d.secrets.filter((x) => x.name.trim()).map((x) => ({ name: x.name.trim(), value: x.stored && !x.value ? null : x.value })) };
}

function ServerForm({ start, onDone, onCancel }: { start: Draft; onDone: (s: McpServer) => void; onCancel: () => void }) {
  const fail = useApp((s) => s.fail);
  const [d, setD] = useState(start);
  const [busy, setBusy] = useState(false);
  const set = (p: Partial<Draft>) => setD((x) => ({ ...x, ...p }));
  const setSecret = (i: number, p: Partial<Secret>) => set({ secrets: d.secrets.map((x, j) => (j === i ? { ...x, ...p } : x)) });
  const urlBad = d.kind !== 'stdio' && d.url.trim() !== '' && !/^https?:\/\/\S+$/.test(d.url.trim());
  const ready = d.name.trim() && (d.kind === 'stdio' ? d.command.trim() : d.url.trim() && !urlBad);
  const save = async () => {
    setBusy(true);
    try {
      const { server } = await transport.request({ type: 'SaveMcpServer', server: inputOf(d) });
      onDone(server);
    } catch (error) {
      fail(error);
    }
    setBusy(false);
  };
  return (
    <div className="form mcp-form">
      {!d.id && (
        <div className="field">
          <span className="label">{t('mcp.presets')}</span>
          <div className="row gap-1 wrap">{PRESETS.map((p) => <button key={p.name} type="button" className="chip onb-try" onClick={() => setD({ ...EMPTY, ...p.draft, secrets: p.draft.secrets ?? [] })}>{p.name}</button>)}</div>
        </div>
      )}
      <div className="grid g2">
        <label className="field"><span className="label">{t('mcp.name')}</span><input className="input" value={d.name} placeholder={t('mcp.ph.name')} onChange={(e) => set({ name: e.target.value })} /></label>
        <div className="field">
          <span className="label">{t('mcp.transport')}</span>
          <div className="seg" role="group" aria-label={t('mcp.transport')}>
            {(['stdio', 'http', 'sse'] as const).map((k) => <button key={k} type="button" className={cx(d.kind === k && 'on')} aria-pressed={d.kind === k} onClick={() => set({ kind: k })}>{t(`mcp.kind.${k}`)}</button>)}
          </div>
        </div>
      </div>
      {d.kind === 'stdio' ? (
        <>
          <div className="grid g2">
            <label className="field"><span className="label">{t('mcp.command')}</span><input className="input mono" value={d.command} placeholder={t('mcp.ph.command')} onChange={(e) => set({ command: e.target.value })} /></label>
            <label className="field"><span className="label">{t('mcp.args')}</span><input className="input mono" value={d.args} placeholder={t('mcp.ph.args')} onChange={(e) => set({ args: e.target.value })} /></label>
          </div>
          <label className="field"><span className="label">{t('mcp.cwd')}</span><input className="input mono" value={d.cwd} placeholder={t('mcp.cwdHint')} onChange={(e) => set({ cwd: e.target.value })} /></label>
        </>
      ) : (
        <label className="field">
          <span className="label">{t('mcp.url')}</span>
          <input className={cx('input mono', urlBad && 'is-error')} value={d.url} placeholder={t('mcp.ph.url')} onChange={(e) => set({ url: e.target.value })} />
          {urlBad && <span className="hint del">{t('mcp.urlBad')}</span>}
        </label>
      )}
      <div className="field">
        <span className="label">{t(d.kind === 'stdio' ? 'mcp.env' : 'mcp.headers')}</span>
        {d.secrets.map((x, i) => (
          <div key={i} className="row gap-1">
            <input className="input mono grow" value={x.name} aria-label={t('mcp.secretName')} placeholder={t(d.kind === 'stdio' ? 'mcp.ph.env' : 'mcp.ph.header')} onChange={(e) => setSecret(i, { name: e.target.value })} />
            <input className="input mono grow" type="password" autoComplete="off" value={x.value} aria-label={t('mcp.secretValue')} placeholder={x.stored ? t('mcp.secretStored') : t('mcp.secretValue')} onChange={(e) => setSecret(i, { value: e.target.value })} />
            <IconButton small label={t('mcp.secretRemove')} icon="x" onClick={() => set({ secrets: d.secrets.filter((_, j) => j !== i) })} />
          </div>
        ))}
        <div><button type="button" className="btn btn-ghost btn-sm" onClick={() => set({ secrets: [...d.secrets, { name: '', value: '', stored: false }] })}><Icon name="plus" size="sm" />{t('mcp.secretAdd')}</button></div>
        <span className="hint">{t('mcp.secretNote')}</span>
      </div>
      <div className="row gap-1">
        <span className="grow" />
        <button type="button" className="btn btn-ghost" onClick={onCancel}>{t('mcp.cancel')}</button>
        <button type="button" className="btn btn-primary" disabled={!ready || busy} onClick={() => void save()}>{busy && <span className="spin" />}{t(d.id ? 'mcp.save' : 'mcp.add')}</button>
      </div>
    </div>
  );
}

// ---------- One server ----------

type Tab = 'tools' | 'resources' | 'prompts';

function Detail({ server, onChanged, onEdit, onBack }: { server: McpServer; onChanged: () => void; onEdit: () => void; onBack: () => void }) {
  const fail = useApp((s) => s.fail);
  const [tab, setTab] = useState<Tab>('tools');
  const [tools, setTools] = useState<McpTool[] | null>(null);
  const [resources, setResources] = useState<McpResource[] | null>(null);
  const [prompts, setPrompts] = useState<McpPrompt[] | null>(null);
  const [waitingLogin, setWaitingLogin] = useState(false);
  const live = server.status === 'connected';
  useEffect(() => {
    if (!live) return;
    const id = server.id;
    transport.request({ type: 'ListMcpTools', server_id: id }).then((r) => setTools(r.tools), () => setTools([]));
    transport.request({ type: 'ListMcpResources', server_id: id }).then((r) => setResources(r.resources), () => setResources([]));
    transport.request({ type: 'ListMcpPrompts', server_id: id }).then((r) => setPrompts(r.prompts), () => setPrompts([]));
  }, [server.id, live]);
  const act = (p: Promise<unknown>) => p.then(onChanged, fail);
  const counts: Record<Tab, number> = { tools: server.tools, resources: server.resources, prompts: server.prompts };

  return (
    <div className="stackg set-page">
      <div className="scr-h island nest">
        <IconButton label={t('mcp.back')} icon="left" onClick={onBack} />
        <ServerIcon server={server} />
        <div className="grow trunc-box"><h4 className="trunc">{server.name}</h4><p className="trunc mono">{where(server.transport)}</p></div>
        <McpStatusBadge s={server} />
        <button type="button" role="switch" aria-checked={server.enabled} aria-label={t('mcp.enabled')} data-tip={t('mcp.enabled')} className={cx('sw-t', server.enabled && 'on')} onClick={() => void act(transport.request({ type: 'SaveMcpServer', server: inputOf({ ...draftOf(server), enabled: !server.enabled }) }))} />
      </div>
      <div className="scr-b island nest inset scroll">
        <div className="set-in stack">
          {server.status === 'failed' && (
            <div className="alert bad nest">
              <Icon name="alert" />
              <div className="grow"><b>{t('mcp.failed')}</b><p>{t('mcp.failedNote')}</p>{server.error && <pre>{server.error}</pre>}
                <div className="acts"><button type="button" className="btn btn-secondary btn-sm" onClick={() => void act(transport.request({ type: 'ReconnectMcpServer', server_id: server.id }))}><Icon name="refresh" size="sm" />{t('mcp.reconnect')}</button><button type="button" className="btn btn-ghost btn-sm" onClick={onEdit}>{t('mcp.edit')}</button></div>
              </div>
            </div>
          )}
          {server.status === 'needs_login' && (
            <div className="alert warn nest">
              <Icon name="key" />
              <div className="grow"><b>{t('mcp.needsLogin')}</b><p>{waitingLogin ? t('mcp.loginWaiting') : t('mcp.needsLoginNote')}</p>
                <div className="acts">
                  <button type="button" className="btn btn-primary btn-sm" onClick={() => { setWaitingLogin(true); signIn(server.id).catch(fail); }}><Icon name="ext" size="sm" />{t('mcp.signIn')}</button>
                  {waitingLogin && <button type="button" className="btn btn-ghost btn-sm" onClick={onChanged}><Icon name="refresh" size="sm" />{t('setup.checkAgain')}</button>}
                </div>
              </div>
            </div>
          )}
          {server.status === 'disabled' && <p className="xs t3">{t('mcp.disabledNote')}</p>}

          <div className="glist nest">
            <div className="gi"><span className="tool-ic k-sea"><Icon name={server.transport.type === 'stdio' ? 'term' : 'globe'} /></span><span className="gi-t"><span>{t(`mcp.kind.${server.transport.type}`)}</span><small className="mono trunc">{where(server.transport)}</small></span><span /></div>
            {server.secret_names.length > 0 && (
              <div className="gi"><span className="tool-ic k-acc"><Icon name="key" /></span><span className="gi-t"><span>{t(server.transport.type === 'stdio' ? 'mcp.env' : 'mcp.headers')}</span><span className="row gap-1 wrap">{server.secret_names.map((n) => <span key={n} className="chip mono">{n} ••••</span>)}</span></span><span /></div>
            )}
            {server.oauth && (
              <div className="gi"><span className="tool-ic k-moss"><Icon name="lock" /></span><span className="gi-t"><span>{t('mcp.oauth')}</span><small>{t(server.signed_in ? 'mcp.signedIn' : 'mcp.signedOut')}</small></span>
                {server.signed_in ? <button type="button" className="btn btn-ghost btn-sm" onClick={() => void act(transport.request({ type: 'McpLogout', server_id: server.id }))}>{t('mcp.signOut')}</button> : <button type="button" className="btn btn-secondary btn-sm" onClick={() => { setWaitingLogin(true); signIn(server.id).catch(fail); }}>{t('mcp.signIn')}</button>}
              </div>
            )}
            {server.imported_from && <div className="gi"><span className="tool-ic k-plum"><Icon name="import" /></span><span className="gi-t"><span>{t('mcp.imported')}</span><small>{server.imported_from}</small></span><span /></div>}
          </div>

          {live && (
            <>
              <div className="seg" role="tablist" aria-label={t('mcp.contents')}>
                {(['tools', 'resources', 'prompts'] as const).map((k) => <button key={k} type="button" role="tab" aria-selected={tab === k} className={cx(tab === k && 'on')} onClick={() => setTab(k)}>{t(`mcp.tab.${k}`)}<span className="t3 num">{counts[k]}</span></button>)}
              </div>
              {tab === 'tools' && <List items={tools} empty="mcp.noTools" row={(x: McpTool) => ({ key: x.name, icon: x.read_only ? 'eye' : 'pencil', cat: x.read_only ? 'k-sky' : 'k-clay', title: x.name, mono: x.full_name, note: x.description, badge: x.read_only ? 'mcp.readOnly' : null })} />}
              {tab === 'resources' && <List items={resources} empty="mcp.noResources" row={(x: McpResource) => ({ key: x.uri, icon: 'file', cat: 'k-sea', title: x.name, mono: x.uri, note: x.description ?? x.mime_type ?? '', badge: null })} />}
              {tab === 'prompts' && <List items={prompts} empty="mcp.noPrompts" row={(x: McpPrompt) => ({ key: x.name, icon: 'list', cat: 'k-plum', title: x.name, mono: x.arguments.map((a) => (a.required ? a.name : `${a.name}?`)).join(', '), note: x.description ?? '', badge: null })} />}
              <p className="xs t3">{t('mcp.insertHint')}</p>
            </>
          )}

          <div className="row gap-1">
            <button type="button" className="btn btn-secondary btn-sm" onClick={onEdit}><Icon name="pencil" size="sm" />{t('mcp.edit')}</button>
            {server.status !== 'failed' && server.enabled && <button type="button" className="btn btn-ghost btn-sm" onClick={() => void act(transport.request({ type: 'ReconnectMcpServer', server_id: server.id }))}><Icon name="refresh" size="sm" />{t('mcp.reconnect')}</button>}
            <span className="grow" />
            <button type="button" className="btn btn-ghost btn-sm del" onClick={() => void transport.request({ type: 'DeleteMcpServer', server_id: server.id }).then(onBack, fail)}><Icon name="trash" size="sm" />{t('mcp.delete')}</button>
          </div>
        </div>
      </div>
    </div>
  );
}

type RowView = { key: string; icon: string; cat: string; title: string; mono: string; note: string; badge: Key | null };

function List<T>({ items, empty, row }: { items: T[] | null; empty: Key; row: (x: T) => RowView }) {
  if (items === null) return <div className="skel w55" />;
  if (!items.length) return <p className="xs t3">{t(empty)}</p>;
  return (
    <div className="glist nest">
      {items.map((x) => {
        const r = row(x);
        return (
          <div key={r.key} className="gi">
            <span className={cx('tool-ic', r.cat)}><Icon name={r.icon} /></span>
            <span className="gi-t"><span className="row gap-1"><span className="med trunc">{r.title}</span>{r.badge && <span className="badge sq">{t(r.badge)}</span>}</span>{r.mono && <small className="mono trunc">{r.mono}</small>}{r.note && <small className="trunc">{r.note}</small>}</span>
            <span />
          </div>
        );
      })}
    </div>
  );
}

// ---------- The catalog ----------

/** Long-term memory in the catalog: a pointer to its own section, never a second copy of the server. */
function MemoryPointer() {
  const setView = useApp((st) => st.setView);
  return (
    <div className="card nest mem-pointer clk" onClick={onCard(() => setView('memory'))}>
      <div className="card-t">
        <span className="mono-t k-plum"><Icon name="memory" /></span>
        <span className="grow trunc-box"><b className="trunc">{t('mcp.memory')}</b><small className="trunc">{t('mcp.memoryBy')}</small></span>
        <span className="badge sq">{t('mcp.managedInMemory')}</span>
      </div>
      <p>{t('mcp.memoryNote')}</p>
      <div className="card-f">
        <span />
        <button type="button" className="btn btn-ghost btn-sm" onClick={() => setView('memory')}>{t('mcp.openMemory')}</button>
      </div>
    </div>
  );
}

function Card({ s, onOpen, onChanged }: { s: McpServer; onOpen: () => void; onChanged: () => void }) {
  const fail = useApp((st) => st.fail);
  return (
    <div className={cx('card nest', s.status === 'failed' && 'is-bad')}>
      <button type="button" className="card-t card-open" aria-label={t('mcp.open', { name: s.name })} onClick={onOpen}>
        <ServerIcon server={s} />
        <span className="grow trunc-box"><b className="trunc">{s.name}</b><small className="trunc">{t(`mcp.kind.${s.transport.type}`)}{s.imported_from && ` · ${t('mcp.from', { source: s.imported_from })}`}</small></span>
        <McpStatusBadge s={s} />
      </button>
      <p className={cx(s.status === 'failed' && 'bad', s.status !== 'failed' && s.status !== 'needs_login' && 'mono trunc2')}>{s.status === 'failed' ? (s.error ?? t('mcp.failedNote')) : s.status === 'needs_login' ? t('mcp.needsLoginNote') : where(s.transport)}</p>
      <div className="card-f">
        <span className="xs t3 trunc">{s.status === 'connected' ? t('mcp.counts', { tools: s.tools, resources: s.resources, prompts: s.prompts }) : s.status === 'disabled' ? t('mcp.off') : t('mcp.counts', { tools: s.tools, resources: s.resources, prompts: s.prompts })}</span>
        {s.status === 'needs_login' ? (
          <button type="button" className="btn btn-primary btn-sm" onClick={() => { signIn(s.id).catch(fail); onOpen(); }}>{t('mcp.signIn')}</button>
        ) : s.status === 'failed' ? (
          <button type="button" className="btn btn-secondary btn-sm" onClick={() => void transport.request({ type: 'ReconnectMcpServer', server_id: s.id }).then(onChanged, fail)}>{t('mcp.reconnect')}</button>
        ) : (
          <button type="button" className="btn btn-ghost btn-sm" onClick={onOpen}>{t('mcp.manage')}</button>
        )}
      </div>
    </div>
  );
}

export function Connectors() {
  const fail = useApp((s) => s.fail);
  const [servers, setServers] = useState<McpServer[] | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [form, setForm] = useState<Draft | null>(null);
  const [q, setQ] = useState('');
  const catalog = useCatalog((s) => s.open);
  const setCatalog = useCatalog((s) => s.set);
  const load = useCallback(() => {
    transport.request({ type: 'ListMcpServers' }).then((r) => setServers(r.servers), (e) => { setServers([]); fail(e); });
  }, [fail]);
  useEffect(load, [load]);

  const current = servers?.find((s) => s.id === open) ?? null;
  if (form) {
    return (
      <div className="stackg set-page">
        <div className="scr-h island nest">
          <IconButton label={t('mcp.back')} icon="left" onClick={() => setForm(null)} />
          <div className="grow trunc-box"><h4 className="trunc">{form.id ? form.name : t('mcp.addTitle')}</h4><p className="trunc">{t('mcp.addNote')}</p></div>
        </div>
        <div className="scr-b island nest inset scroll"><div className="set-in"><ServerForm start={form} onCancel={() => setForm(null)} onDone={(s) => { setForm(null); setOpen(s.id); load(); }} /></div></div>
      </div>
    );
  }
  if (catalog && !current) {
    return (
      <McpCatalog
        servers={servers ?? []}
        onBack={() => setCatalog(false)}
        onOpen={(id) => {
          setCatalog(false);
          setOpen(id);
        }}
        onInstalled={(s) => {
          setCatalog(false);
          setOpen(s.id);
          load();
          if (s.oauth && !s.signed_in) signIn(s.id).catch(fail);
        }}
      />
    );
  }
  if (current) return <Detail key={current.id} server={current} onChanged={load} onEdit={() => setForm(draftOf(current))} onBack={() => setOpen(null)} />;

  const shown = (servers ?? []).filter((s) => !isMemoryServer(s.transport.type === 'stdio' ? null : s.transport.url) && (!q || s.name.toLowerCase().includes(q.toLowerCase())));
  return (
    <div className="stackg set-page fill">
      <div className="scr-h island nest">
        <div className="grow trunc-box"><h4 className="trunc">{t('nav.connectors')}</h4><p className="trunc">{t('mcp.note')}</p></div>
        <span className="in-wrap w-search"><Icon name="search" /><input className="input" value={q} aria-label={t('mcp.search')} placeholder={t('mcp.search')} onChange={(e) => setQ(e.target.value)} /></span>
        <button type="button" className="btn btn-secondary" onClick={() => setCatalog(true)}><Icon name="grid" />{t('catalog.open')}</button>
        <button type="button" className="btn btn-secondary" onClick={() => setForm(EMPTY)}><Icon name="plus" />{t('mcp.addTitle')}</button>
      </div>
      <div className="scr-b island nest inset scroll">
        {servers === null ? (
          <div className="skel w55" />
        ) : shown.length ? (
          <div className="cards">{!q && <MemoryPointer />}{shown.map((s) => <Card key={s.id} s={s} onOpen={() => setOpen(s.id)} onChanged={load} />)}</div>
        ) : (
          <div className="empty nest set-empty">
            <span className="ic"><Icon name="plug" /></span>
            <b>{t(q ? 'mcp.nothingFound' : 'mcp.none')}</b>
            <p>{t(q ? 'mcp.nothingFoundText' : 'mcp.noneText')}</p>
            {!q && <button type="button" className="btn btn-secondary btn-sm" onClick={() => setForm(EMPTY)}><Icon name="plus" size="sm" />{t('mcp.addTitle')}</button>}
          </div>
        )}
      </div>
    </div>
  );
}
