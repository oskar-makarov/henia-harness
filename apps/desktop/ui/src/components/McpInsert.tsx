// The composer button that puts an MCP resource or prompt into the message being written.
import { useEffect, useState } from 'react';
import type { McpServer } from '@protocol/McpServer';
import type { McpResource } from '@protocol/McpResource';
import type { McpPrompt } from '@protocol/McpPrompt';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t } from '../i18n';
import { Icon } from './ui';

type Item = { server: McpServer; resource?: McpResource; prompt?: McpPrompt };

export function Picker({ onInsert, close }: { onInsert: (text: string) => void; close: () => void }) {
  const fail = useApp((s) => s.fail);
  const setView = useApp((s) => s.setView);
  const [items, setItems] = useState<Item[] | null>(null);
  const [asking, setAsking] = useState<Item | null>(null);
  const [args, setArgs] = useState<Record<string, string>>({});
  const [busy, setBusy] = useState(false);
  const [query, setQuery] = useState('');

  // Loaded when the menu opens: the servers that are connected, then what each offers.
  useEffect(() => {
    let live = true;
    void (async () => {
      try {
        const { servers } = await transport.request({ type: 'ListMcpServers' });
        const ready = servers.filter((s) => s.status === 'connected' && (s.resources || s.prompts));
        const lists = await Promise.all(
          ready.map(async (server) => {
            const [r, p] = await Promise.all([
              server.resources ? transport.request({ type: 'ListMcpResources', server_id: server.id }).then((x) => x.resources, () => []) : [],
              server.prompts ? transport.request({ type: 'ListMcpPrompts', server_id: server.id }).then((x) => x.prompts, () => []) : [],
            ]);
            return [...r.map((resource) => ({ server, resource })), ...p.map((prompt) => ({ server, prompt }))];
          }),
        );
        if (live) setItems(lists.flat());
      } catch (error) {
        if (live) setItems([]);
        fail(error);
      }
    })();
    return () => {
      live = false;
    };
  }, [fail]);

  const insert = async (it: Item, values: Record<string, string>) => {
    setBusy(true);
    try {
      const { text } = it.resource
        ? await transport.request({ type: 'ReadMcpResource', server_id: it.server.id, uri: it.resource.uri })
        : await transport.request({ type: 'GetMcpPrompt', server_id: it.server.id, name: it.prompt!.name, arguments: Object.entries(values).filter(([, v]) => v.trim()) });
      onInsert(text);
      close();
    } catch (error) {
      fail(error);
    }
    setBusy(false);
  };

  if (asking?.prompt) {
    const missing = asking.prompt.arguments.some((a) => a.required && !args[a.name]?.trim());
    return (
      <div className="mcp-args">
        <div className="mh caps">{asking.prompt.name}</div>
        {asking.prompt.arguments.map((a) => (
          <label key={a.name} className="field">
            <span className="label">{a.name}{!a.required && <span className="t3"> · {t('mcpIns.optional')}</span>}</span>
            <input className="input" value={args[a.name] ?? ''} placeholder={a.description ?? ''} onChange={(e) => setArgs({ ...args, [a.name]: e.target.value })} />
          </label>
        ))}
        <div className="row gap-1">
          <button type="button" className="btn btn-ghost btn-sm" onClick={() => setAsking(null)}>{t('setup.back')}</button>
          <span className="grow" />
          <button type="button" className="btn btn-primary btn-sm" disabled={missing || busy} onClick={() => void insert(asking, args)}>{busy && <span className="spin" />}{t('mcpIns.insert')}</button>
        </div>
      </div>
    );
  }

  const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  const shown = (items ?? []).filter((it) => words.every((w) => `${it.resource?.name ?? it.prompt?.name ?? ''} ${it.server.name}`.toLowerCase().includes(w)));
  return (
    <>
      {(items?.length ?? 0) >= 8 && (
        <div className="pick-s">
          <Icon name="search" size="sm" />
          <input className="pick-q" autoFocus value={query} placeholder={t('pick.search')} aria-label={t('pick.search')} onChange={(e) => setQuery(e.target.value)} />
        </div>
      )}
      <div className="mh caps">{t('mcpIns.title')}</div>
      {items === null ? (
        <div className="mi" aria-busy="true"><span className="spin" /><span className="trunc">{t('mcpIns.loading')}</span></div>
      ) : items.length ? (
        <div className="pick-list scroll">
        {!shown.length && <div className="mi is-disabled pick-none">{t('pick.none')}</div>}
        {shown.map((it) => (
          <button
            key={`${it.server.id}|${it.resource?.uri ?? it.prompt?.name}`}
            type="button"
            role="menuitem"
            className="mi"
            disabled={busy}
            onClick={() => (it.prompt?.arguments.length ? (setArgs({}), setAsking(it)) : void insert(it, {}))}
          >
            <Icon name={it.resource ? 'file' : 'list'} size="sm" />
            <span className="trunc">{it.resource?.name ?? it.prompt?.name}</span>
            <span className="end trunc">{it.server.name}</span>
          </button>
        ))}
        </div>
      ) : (
        <>
          <p className="xs t3 mcp-empty">{t('mcpIns.none')}</p>
          <button type="button" role="menuitem" className="mi" onClick={() => { setView('connectors'); close(); }}><Icon name="plug" size="sm" /><span className="trunc">{t('mcpIns.open')}</span></button>
        </>
      )}
    </>
  );
}

