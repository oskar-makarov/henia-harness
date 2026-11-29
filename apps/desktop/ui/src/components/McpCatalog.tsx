// The MCP catalog: servers vendors run themselves (sign in, nothing to install) and local
// ones, by category, installed in one click into the same connections as servers added by
// hand. Details, requirements and where the data came from are in a side sheet.
import { useEffect, useMemo, useRef, useState } from 'react';
import { create } from 'zustand';
import type { McpServer } from '@protocol/McpServer';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t, type Key } from '../i18n';
import { cx } from '../lib/format';
import { shell } from '../lib/shell';
import { pickFolder } from '../lib/folder';
import {
  CATALOG,
  CATALOG_CHECKED,
  CATEGORIES,
  byOrder,
  freeName,
  installedAs,
  kindOf,
  matches,
  missing,
  toInput,
  type Answers,
  type CatalogServer,
  type Category,
  type Kind,
  type Runtime,
} from '../lib/mcpCatalog';
import { CatalogIcon } from './McpIcon';
import { McpStatusBadge } from './McpStatus';
import { Icon, IconButton } from './ui';

const RUNTIME: Record<Runtime, { label: Key; note: Key; icon: string }> = {
  node: { label: 'catalog.runtime.node', note: 'catalog.needs.node', icon: 'term' },
  uv: { label: 'catalog.runtime.uv', note: 'catalog.needs.uv', icon: 'term' },
  docker: { label: 'catalog.runtime.docker', note: 'catalog.needs.docker', icon: 'layers' },
  remote: { label: 'catalog.runtime.remote', note: 'catalog.needs.remote', icon: 'globe' },
};

const CAT_ICON: Record<Category, string> = {
  development: 'code',
  design: 'pencil',
  knowledge: 'file',
  projects: 'list',
  communication: 'chat',
  data: 'db',
  cloud: 'cloud',
  sales: 'users',
  marketing: 'megaphone',
  finance: 'wallet',
  search: 'search',
  ai: 'sparkle',
  automation: 'zap',
  productivity: 'calendar',
};

type Group = 'all' | 'popular' | Category;
type KindFilter = 'all' | Kind;

function openUrl(url: string) {
  if (shell) void shell.openUrl(url);
  else window.open(url, '_blank', 'noopener');
}

/** What runs it, in a few words: sign in, a key, or the program it needs here. */
function kindText(s: CatalogServer): string {
  if (s.runtime !== 'remote') return t(`catalog.short.${s.runtime}`);
  if (s.oauth) return t('catalog.short.oauth');
  return s.secrets.length ? t('catalog.short.key') : t('catalog.short.open');
}

const asks = (s: CatalogServer) => s.fields.length + s.secrets.length > 0;

function Card({ s, server, busy, onShow, onInstall, onOpen }: { s: CatalogServer; server?: McpServer; busy: boolean; onShow: () => void; onInstall: () => void; onOpen: (id: string) => void }) {
  return (
    <div className={cx('card nest cat-card', s.status === 'archived' && 'is-old')}>
      <button type="button" className="cat-hit" aria-label={t('catalog.about', { name: s.name })} onClick={onShow} />
      <div className="cat-top">
        <CatalogIcon s={s} />
        <span className="cat-name">
          <b className="trunc" dir="auto">{s.name}</b>
          {s.status === 'archived' ? <span className="badge wait">{t('catalog.archived')}</span> : s.beta && <span className="badge">{t('catalog.beta')}</span>}
        </span>
      </div>
      <p className="cat-desc" dir="auto">{s.description}</p>
      <div className="cat-foot">
        <span className="cat-kind trunc"><Icon name={kindOf(s) === 'remote' ? 'globe' : 'term'} size="xs" />{kindText(s)}</span>
        {server ? (
          <button type="button" className="cat-act cat-state" aria-label={t('catalog.manageName', { name: s.name })} onClick={() => onOpen(server.id)}><McpStatusBadge s={server} /></button>
        ) : (
          <button type="button" className={cx('btn btn-sm cat-act', asks(s) ? 'btn-ghost' : 'btn-secondary')} disabled={busy} aria-label={t(asks(s) ? 'catalog.setUpName' : 'catalog.addName', { name: s.name })} onClick={asks(s) ? onShow : onInstall}>
            {busy ? <span className="spin" /> : <Icon name={asks(s) ? 'sliders' : 'plus'} size="sm" />}
            {t(asks(s) ? 'catalog.setUp' : s.runtime === 'remote' ? 'catalog.connect' : 'catalog.install')}
          </button>
        )}
      </div>
    </div>
  );
}

function Row({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="cat-row">
      <dt>{label}</dt>
      <dd>{children}</dd>
    </div>
  );
}

function Sheet({ s, server, onClose, onInstall, onOpen }: { s: CatalogServer; server?: McpServer; onClose: () => void; onInstall: (a: Answers) => Promise<void>; onOpen: (id: string) => void }) {
  const [a, setA] = useState<Answers>({ fields: {}, secrets: {} });
  const [busy, setBusy] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  const rt = RUNTIME[s.runtime];
  useEffect(() => {
    const before = document.activeElement as HTMLElement | null;
    (box.current?.querySelector<HTMLElement>('input') ?? box.current?.querySelector<HTMLElement>('.cat-sheet-h button'))?.focus();
    return () => before?.focus();
  }, [s.id]);
  const install = async () => {
    setBusy(true);
    await onInstall(a);
    setBusy(false);
  };
  const id = (k: string) => `cat-${s.id}-${k}`;
  const run = s.transport === 'stdio' ? [s.command, ...(s.args ?? [])].join(' ') : (s.url ?? '');
  return (
    <>
      <div className="cat-scrim" onPointerDown={onClose} />
      <div
        ref={box}
        className="cat-sheet nest"
        role="dialog"
        aria-label={s.name}
        onKeyDown={(e) => {
          if (e.key === 'Escape') {
            e.stopPropagation();
            onClose();
          }
        }}
      >
        <div className="cat-sheet-h">
          <CatalogIcon s={s} size="lg" />
          <div className="grow trunc-box">
            <h4 className="trunc" dir="auto">{s.name}</h4>
            <small className="trunc">{s.domain}</small>
          </div>
          <IconButton small label={t('common.close')} icon="x" onClick={onClose} />
        </div>
        <div className="cat-sheet-b scroll">
          <p className="cat-sheet-d" dir="auto">{s.description}</p>
          <div className="cat-tags">
            <span className="chip"><Icon name="grid" size="xs" />{t(`catalog.cat.${s.category}`)}</span>
            <span className="chip"><Icon name={kindOf(s) === 'remote' ? 'globe' : 'term'} size="xs" />{kindText(s)}</span>
            {s.beta && <span className="chip">{t('catalog.beta')}</span>}
            {s.status === 'archived' && <span className="chip warn">{t('catalog.archived')}</span>}
          </div>
          {s.status === 'archived' && <p className="xs t3">{t('catalog.archivedNote')}</p>}
          {!server && asks(s) && (
            <div className="form cat-form">
              {s.fields.map((f) => (
                <div key={f.key} className="field">
                  <label className="label" htmlFor={id(f.key)}>{f.label}</label>
                  <div className="row gap-1">
                    <input id={id(f.key)} className="input mono grow" value={a.fields[f.key] ?? ''} placeholder={f.placeholder} onChange={(e) => setA((x) => ({ ...x, fields: { ...x.fields, [f.key]: e.target.value } }))} />
                    {f.kind === 'path' && shell && (
                      <IconButton small kind="secondary" label={t('catalog.browse')} icon="folder" onClick={() => void pickFolder(f.label).then((p) => p && setA((x) => ({ ...x, fields: { ...x.fields, [f.key]: p } })))} />
                    )}
                  </div>
                </div>
              ))}
              {s.secrets.map((x) => (
                <div key={x.name} className="field">
                  <label className="label" htmlFor={id(x.name)}>{x.label} <span className="mono t3">{x.name}</span></label>
                  <input id={id(x.name)} className="input mono" type="password" autoComplete="off" value={a.secrets[x.name] ?? ''} placeholder={x.placeholder} onChange={(e) => setA((y) => ({ ...y, secrets: { ...y.secrets, [x.name]: e.target.value } }))} />
                </div>
              ))}
              {s.secrets.length > 0 && <p className="xs t3">{t('catalog.secretNote')}</p>}
            </div>
          )}
          <dl className="cat-facts">
            <Row label={t('catalog.d.runs')}>{t(rt.label)}</Row>
            <Row label={t('catalog.d.needs')}>{t(rt.note)}</Row>
            {s.runtime === 'remote' && <Row label={t('catalog.d.signIn')}>{t(s.oauth ? 'catalog.signIn.oauth' : s.secrets.length ? 'catalog.signIn.key' : 'catalog.signIn.none')}</Row>}
            <Row label={t(s.transport === 'stdio' ? 'catalog.d.command' : 'catalog.d.address')}><code className="mono cat-code" dir="ltr">{run}</code></Row>
            {s.registry && <Row label={t('catalog.d.registry')}><code className="mono cat-code" dir="ltr">{s.registry}</code></Row>}
            <Row label={t('catalog.d.source')}>
              <button type="button" className="cat-link trunc" onClick={() => openUrl(s.source)}>{s.source.replace(/^https:\/\//, '')}</button>
            </Row>
            <Row label={t('catalog.d.checked')}>{s.checked}</Row>
          </dl>
        </div>
        <div className="cat-sheet-f">
          <button type="button" className="btn btn-ghost btn-sm" onClick={() => openUrl(s.homepage)}><Icon name="ext" size="sm" />{t('catalog.docs')}</button>
          {server ? (
            <button type="button" className="btn btn-secondary btn-sm" onClick={() => onOpen(server.id)}><Icon name="sliders" size="sm" />{t('catalog.manage')}</button>
          ) : (
            <button type="button" className="btn btn-primary btn-sm" disabled={busy || missing(s, a).length > 0} aria-label={t('catalog.addName', { name: s.name })} onClick={() => void install()}>
              {busy ? <span className="spin" /> : <Icon name="plus" size="sm" />}
              {t(s.runtime === 'remote' ? 'catalog.connect' : 'catalog.install')}
            </button>
          )}
        </div>
      </div>
    </>
  );
}

/** Whether Connectors shows the catalog, so the palette can open it there. */
export const useCatalog = create<{ open: boolean; set(open: boolean): void }>((set) => ({ open: false, set: (open) => set({ open }) }));

export function McpCatalog({ servers, onBack, onInstalled, onOpen }: { servers: McpServer[]; onBack: () => void; onInstalled: (server: McpServer) => void; onOpen: (id: string) => void }) {
  const fail = useApp((s) => s.fail);
  const [q, setQ] = useState('');
  const [group, setGroup] = useState<Group>('popular');
  const [kind, setKind] = useState<KindFilter>('all');
  const [shownId, setShownId] = useState<string | null>(null);
  const [busy, setBusy] = useState<string | null>(null);

  const found = useMemo(() => CATALOG.filter((s) => (kind === 'all' || kindOf(s) === kind) && (!q || matches(s, q, t(`catalog.cat.${s.category}`)))).sort(byOrder), [q, kind]);
  const inGroup = (s: CatalogServer, g: Group) => g === 'all' || (g === 'popular' ? !!s.popular : s.category === g);
  const shown = found.filter((s) => inGroup(s, group));
  const count = (g: Group) => found.filter((s) => inGroup(s, g)).length;
  const sheet = CATALOG.find((s) => s.id === shownId);

  const install = async (s: CatalogServer, a: Answers = { fields: {}, secrets: {} }) => {
    setBusy(s.id);
    try {
      const { server } = await transport.request({ type: 'SaveMcpServer', server: toInput(s, a, freeName(s.id, servers.map((x) => x.name))) });
      onInstalled(server);
    } catch (error) {
      fail(error);
    } finally {
      setBusy(null);
    }
  };

  const groups: Group[] = ['popular', 'all', ...CATEGORIES.filter((c) => CATALOG.some((s) => s.category === c))];
  const title = (g: Group) => (g === 'all' ? t('catalog.all') : g === 'popular' ? t('catalog.popular') : t(`catalog.cat.${g}`));
  const icon = (g: Group) => (g === 'all' ? 'grid' : g === 'popular' ? 'star' : CAT_ICON[g]);

  return (
    <div className="stackg set-page">
      <div className="scr-h island nest">
        <IconButton label={t('mcp.back')} icon="left" onClick={onBack} />
        <div className="grow trunc-box"><h4 className="trunc">{t('catalog.title')}</h4><p className="trunc">{t('catalog.note', { count: CATALOG.length, date: CATALOG_CHECKED })}</p></div>
        <span className="in-wrap w-search">
          <Icon name="search" />
          <input
            className="input"
            type="search"
            value={q}
            aria-label={t('catalog.search')}
            placeholder={t('catalog.search')}
            onChange={(e) => {
              setQ(e.target.value);
              if (e.target.value && group === 'popular') setGroup('all');
            }}
          />
        </span>
      </div>
      <div className="scr-b island nest inset cat-body">
        <nav className="cat-nav scroll" aria-label={t('catalog.groups')}>
          {groups.map((g) => (
            <button key={g} type="button" className={cx('nav', group === g && 'on', !count(g) && 'is-empty')} aria-current={group === g ? 'true' : undefined} onClick={() => setGroup(g)}>
              <Icon name={icon(g)} />
              <span className="trunc">{title(g)}</span>
              <span className="end">{count(g)}</span>
            </button>
          ))}
        </nav>
        <div className="cat-main scroll">
          <div className="cat-bar">
            <h5 className="trunc">{title(group)}</h5>
            <div className="seg" role="radiogroup" aria-label={t('catalog.kind')}>
              {(['all', 'remote', 'local'] as const).map((k) => (
                <button key={k} type="button" role="radio" aria-checked={kind === k} className={cx(kind === k && 'on')} data-tip={k === 'all' ? undefined : t(`catalog.kindTip.${k}`)} onClick={() => setKind(k)}>
                  {t(`catalog.kind.${k}`)}
                </button>
              ))}
            </div>
          </div>
          {shown.length ? (
            <div className="cat-grid">
              {shown.map((s) => (
                <Card key={s.id} s={s} server={installedAs(s, servers)} busy={busy === s.id} onShow={() => setShownId(s.id)} onInstall={() => void install(s)} onOpen={onOpen} />
              ))}
            </div>
          ) : (
            <div className="empty nest"><span className="ic"><Icon name="plug" /></span><b>{t('mcp.nothingFound')}</b><p>{t('catalog.nothingText')}</p></div>
          )}
        </div>
        {sheet && <Sheet key={sheet.id} s={sheet} server={installedAs(sheet, servers)} onClose={() => setShownId(null)} onInstall={(a) => install(sheet, a)} onOpen={onOpen} />}
      </div>
    </div>
  );
}
