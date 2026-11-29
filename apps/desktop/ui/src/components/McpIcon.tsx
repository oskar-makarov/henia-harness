// The icon of an MCP server: the vendor's own mark for catalog entries (kept in the app),
// the favicon of the server's own domain for servers added by address (fetched once by the
// core and kept there), and two letters when there is neither.
import { useEffect } from 'react';
import { create } from 'zustand';
import type { McpServer } from '@protocol/McpServer';
import { transport } from '../transport';
import { cx } from '../lib/format';
import { catalogEntryOf, type CatalogServer } from '../lib/mcpCatalog';

const files = import.meta.glob('../data/catalog-icons/*.{png,svg}', { eager: true, query: '?url', import: 'default' }) as Record<string, string>;

/** Catalog icons by entry id. */
export const CATALOG_ICONS: Record<string, string> = Object.fromEntries(Object.entries(files).map(([path, url]) => [path.replace(/^.*\/|\.\w+$/g, ''), url]));

const TONES = ['k-plum', 'k-sky', 'k-sea', 'k-clay', 'k-moss', 'k-rose'];

export function initials(name: string): string {
  const words = name.split(' (')[0].replace(/[^\p{L}\p{N} ]/gu, ' ').split(/\s+/).filter(Boolean);
  return (words.length > 1 ? words[0][0] + words[1][0] : (words[0] ?? '?').slice(0, 2)).toUpperCase();
}

/** Favicons of added servers, asked of the core once per server while the app runs. */
const useFavicons = create<{ icons: Record<string, string | null>; ask(id: string): void }>((set, get) => ({
  icons: {},
  ask(id) {
    if (id in get().icons) return;
    set((s) => ({ icons: { ...s.icons, [id]: null } }));
    transport.request({ type: 'McpServerIcon', server_id: id }).then(
      (r) => r.icon && set((s) => ({ icons: { ...s.icons, [id]: r.icon } })),
      () => undefined,
    );
  },
}));

export function McpIcon({ name, src, size = 'md' }: { name: string; src?: string | null; size?: 'md' | 'lg' }) {
  if (src) {
    return (
      <span className={cx('srv-ic', size === 'lg' && 'lg')}>
        <img src={src} alt="" draggable={false} />
      </span>
    );
  }
  return <span className={cx('mono-t srv-ic-t', size === 'lg' && 'lg', TONES[name.length % TONES.length])}>{initials(name)}</span>;
}

export function CatalogIcon({ s, size }: { s: CatalogServer; size?: 'md' | 'lg' }) {
  return <McpIcon name={s.name} src={CATALOG_ICONS[s.id]} size={size} />;
}

/** An added server: its catalog icon if it came from the catalog, else its own favicon. */
export function ServerIcon({ server, size }: { server: McpServer; size?: 'md' | 'lg' }) {
  const entry = catalogEntryOf(server);
  const own = entry ? CATALOG_ICONS[entry.id] : undefined;
  const remote = server.transport.type !== 'stdio';
  const icon = useFavicons((s) => s.icons[server.id]);
  const ask = useFavicons((s) => s.ask);
  useEffect(() => {
    if (!own && remote) ask(server.id);
  }, [own, remote, ask, server.id]);
  return <McpIcon name={server.name} src={own ?? icon} size={size} />;
}
