// Settings: a list of sections in place of the session list, one section on the right.
import { lazy, Suspense, useEffect, useState, type ReactNode } from 'react';
import type { InventoryItem } from '@protocol/InventoryItem';
import { transport } from '../transport';
import { UsageHistory } from '../components/Spend';
import { Import } from './Onboarding';
import { useApp, type View } from '../state/store';
import { t, type Key } from '../i18n';
import { cx } from '../lib/format';
import { Icon } from '../components/ui';
import { General, UpdatesPage } from './General';
import { Appearance } from './Appearance';
import { Providers } from './Providers';
import { SystemPrompt } from './SystemPrompt';
import { About } from './About';
import { Defaults, Engines, Permissions } from './Agents';
import { Connectors } from './Connectors';
import { Skills } from './Skills';
import { Tasks } from './Tasks';
import { Privacy } from './Privacy';
import { MemoryPage } from './Memory';
import { Support } from './Support';
import { Web } from './Web';
import { Secrets } from './Secrets';
import { Processes } from './Processes';
import { DataPage } from './DataFolder';
import { CardPage, HooksPage, KnowledgePage, PromisesPage, QualityPage, RulesPage, StylesPage } from './Project';
import { IsolationPage } from './Isolation';
import { Relay } from './Relay';

// The QR encoder is loaded only when Remote access opens.
const Remote = lazy(() => import('./Remote').then((m) => ({ default: m.Remote })));

export type Section = Exclude<View, 'session' | 'welcome'>;

type Item = { id: Section; icon: string; label: Key; needsSession?: boolean; needsProject?: boolean };

const GROUPS: { title: Key; items: Item[] }[] = [
  {
    title: 'settings.group.app',
    items: [
      { id: 'general', icon: 'sliders', label: 'settings.general' },
      { id: 'appearance', icon: 'sun', label: 'settings.appearance' },
      { id: 'updates', icon: 'down-to', label: 'update.title' },
      { id: 'data', icon: 'db', label: 'data.title' },
      { id: 'processes', icon: 'monitor', label: 'proc.title' },
      { id: 'support', icon: 'mail', label: 'settings.support' },
      { id: 'about', icon: 'info', label: 'settings.about' },
    ],
  },
  {
    title: 'settings.group.agents',
    items: [
      { id: 'engines', icon: 'term', label: 'settings.engines' },
      { id: 'providers', icon: 'cpu', label: 'settings.providers' },
      { id: 'relay', icon: 'wallet', label: 'settings.relay' },
      { id: 'defaults', icon: 'node', label: 'setup.defaults' },
      { id: 'prompt', icon: 'eye', label: 'settings.prompt', needsSession: true },
      { id: 'styles', icon: 'pencil', label: 'project.styles' },
    ],
  },
  {
    title: 'settings.group.safety',
    items: [
      { id: 'permissions', icon: 'shield', label: 'perm.title' },
      { id: 'isolation', icon: 'lock', label: 'isolation.title' },
      { id: 'secrets', icon: 'key', label: 'settings.secrets' },
      { id: 'privacy', icon: 'chart', label: 'settings.privacy' },
    ],
  },
  {
    title: 'settings.group.project',
    items: [
      { id: 'card', icon: 'list', label: 'project.card', needsProject: true },
      { id: 'rules', icon: 'file', label: 'project.rules', needsProject: true },
      { id: 'knowledge', icon: 'folder', label: 'project.knowledge', needsProject: true },
      { id: 'hooks', icon: 'repeat', label: 'project.hooks', needsProject: true },
      { id: 'quality', icon: 'shield', label: 'project.quality', needsProject: true },
      { id: 'promises', icon: 'check', label: 'project.promises', needsProject: true },
    ],
  },
  {
    title: 'settings.group.extend',
    items: [
      { id: 'tasks', icon: 'clock', label: 'nav.tasks' },
      { id: 'connectors', icon: 'plug', label: 'nav.connectors' },
      { id: 'skills', icon: 'layers', label: 'nav.skills' },
      { id: 'memory', icon: 'memory', label: 'settings.memory' },
      { id: 'web', icon: 'globe', label: 'settings.web' },
      { id: 'import', icon: 'import', label: 'importer.title' },
    ],
  },
  {
    title: 'settings.group.access',
    items: [
      { id: 'usage', icon: 'wallet', label: 'usage.title' },
      { id: 'remote', icon: 'phone', label: 'remote.title' },
    ],
  },
];

/**
 * The section list, shown where the session list is while settings are open. Only the group
 * of the open section is unfolded; the search finds a section by its name or its group.
 */
export function SettingsNav({ view }: { view: Section }) {
  const setView = useApp((s) => s.setView);
  const hasSession = useApp((s) => s.activeId !== null);
  const hasProject = useApp((s) => !!s.projectPath);
  const [query, setQuery] = useState('');
  const [unfolded, setUnfolded] = useState<Set<Key>>(() => new Set());
  const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const off = (it: Item) => (it.needsSession && !hasSession) || (it.needsProject && !hasProject);
  const groups = GROUPS.map((g) => ({
    ...g,
    items: g.items.filter((it) => words.every((w) => `${t(it.label)} ${t(g.title)}`.toLowerCase().includes(w))),
  })).filter((g) => g.items.length);
  const first = groups.flatMap((g) => g.items).find((it) => !off(it));
  const toggle = (title: Key) => setUnfolded((old) => {
    const next = new Set(old);
    if (next.has(title)) next.delete(title);
    else next.add(title);
    return next;
  });
  return (
    <aside className="side island nest" aria-label={t('nav.settings')}>
      <button type="button" className="nav" onClick={() => setView(hasSession ? 'session' : 'welcome')}>
        <Icon name="left" /><span className="trunc">{hasSession ? t('settings.backToSession') : t('settings.back')}</span>
      </button>
      <label className="pick-s set-search">
        <Icon name="search" size="sm" />
        <input
          className="pick-q"
          type="search"
          value={query}
          placeholder={t('settings.search')}
          aria-label={t('settings.search')}
          onChange={(e) => setQuery(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === 'Enter' && first) setView(first.id);
            if (e.key === 'Escape' && query) { e.stopPropagation(); setQuery(''); }
          }}
        />
      </label>
      <nav className="side-list scroll set-nav">
        {!groups.length && <p className="xs t3 set-none">{t('pick.none')}</p>}
        {groups.map((g) => {
          const current = g.items.some((it) => it.id === view);
          const open = words.length > 0 || current || unfolded.has(g.title);
          return (
            <div key={g.title} className="set-group">
              <button type="button" className="caps set-group-h" aria-expanded={open} disabled={words.length > 0 || current} onClick={() => toggle(g.title)}>
                <Icon name={open ? 'down' : 'right'} size="xs" /><span className="trunc">{t(g.title)}</span>
                {!open && <span className="end num">{g.items.length}</span>}
              </button>
              {open && g.items.map((it) => (
                <button key={it.id} type="button" className={cx('nav', view === it.id && 'on')} aria-current={view === it.id ? 'page' : undefined} disabled={off(it)} onClick={() => setView(it.id)}>
                  <Icon name={it.icon} /><span className="trunc">{t(it.label)}</span>
                  {off(it) && <span className="end">{t(it.needsProject ? 'settings.needsProject' : 'settings.needsSession')}</span>}
                </button>
              ))}
            </div>
          );
        })}
      </nav>
    </aside>
  );
}

/** A section with a header island and a scrolling body island. */
export function Page(p: { title: Key; note: Key; actions?: ReactNode; children: ReactNode }) {
  return (
    <div className="stackg set-page">
      <div className="scr-h island nest">
        <div className="grow trunc-box"><h4 className="trunc">{t(p.title)}</h4><p className="trunc">{t(p.note)}</p></div>
        {p.actions}
      </div>
      <div className="scr-b island nest inset scroll"><div className="set-in">{p.children}</div></div>
    </div>
  );
}

/** Brings MCP servers, skills and instructions over from other agents, as the first run does. */
function ImportPage() {
  const project = useApp((s) => s.projectPath);
  const setView = useApp((s) => s.setView);
  const [items, setItems] = useState<InventoryItem[] | null>(null);
  const [notes, setNotes] = useState<string[]>([]);
  const [round, setRound] = useState(0);
  useEffect(() => {
    transport.request({ type: 'ImportInventory', project_path: project }).then((r) => { setItems(r.items); setNotes(r.notes); }, () => setItems([]));
  }, [project, round]);
  return (
    <Page title="importer.title" note="importer.note" actions={<button type="button" className="btn btn-ghost btn-sm" onClick={() => setRound((n) => n + 1)}><Icon name="refresh" size="sm" />{t('importer.again')}</button>}>
      {items === null ? <p className="row gap-1 t3"><span className="spin" />{t('setup.looking')}</p> : items.length ? <Import key={round} items={items} notes={notes} onDone={() => undefined} onOpenConnectors={() => setView('connectors')} /> : (
        <div className="empty nest set-empty"><span className="ic"><Icon name="import" /></span><b>{t('importer.none')}</b><p>{t('importer.noneText')}</p></div>
      )}
    </Page>
  );
}

export function Settings({ view }: { view: Section }) {
  return (
    <div className="settings">
      {view === 'general' && <General />}
      {view === 'appearance' && <Appearance />}
      {view === 'updates' && <UpdatesPage />}
      {view === 'about' && <About />}
      {view === 'engines' && <Engines />}
      {view === 'providers' && <Providers />}
      {view === 'defaults' && <Defaults />}
      {view === 'permissions' && <Permissions />}
      {view === 'isolation' && <IsolationPage />}
      {view === 'prompt' && <SystemPrompt />}
      {view === 'import' && <ImportPage />}
      {view === 'usage' && <Page title="usage.title" note="usage.note"><UsageHistory /></Page>}
      {view === 'remote' && <Suspense fallback={null}><Remote /></Suspense>}
      {view === 'connectors' && <Connectors />}
      {view === 'skills' && <Skills />}
      {view === 'privacy' && <Privacy />}
      {view === 'memory' && <MemoryPage />}
      {view === 'support' && <Support />}
      {view === 'web' && <Web />}
      {view === 'secrets' && <Secrets />}
      {view === 'processes' && <Processes />}
      {view === 'data' && <DataPage />}
      {view === 'card' && <CardPage />}
      {view === 'rules' && <RulesPage />}
      {view === 'knowledge' && <KnowledgePage />}
      {view === 'hooks' && <HooksPage />}
      {view === 'quality' && <QualityPage />}
      {view === 'promises' && <PromisesPage />}
      {view === 'styles' && <StylesPage />}
      {view === 'relay' && <Relay />}
      {view === 'tasks' && <Tasks />}
    </div>
  );
}
