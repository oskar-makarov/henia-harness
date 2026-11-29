// Settings, Internet: the search provider of web_search, its keys, and local addresses for web_fetch.
import { useEffect, useState } from 'react';
import type { WebSearchProvider, WebSettings, WebStatus } from '../protocol/types';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t, type Key } from '../i18n';
import { Icon } from '../components/ui';
import { Choice, Toggle } from '../components/rows';
import { Page } from './Settings';

type Search = WebSearchProvider | 'off';

const SEARCH: { id: Search; label: Key }[] = [
  { id: 'off', label: 'web.search.off' },
  { id: 'venice', label: 'web.search.venice' },
  { id: 'brave', label: 'web.search.brave' },
  { id: 'tavily', label: 'web.search.tavily' },
];

/** A key field: shows whether one is stored, never the key itself. */
function KeyRow({ id, label, stored, onSave }: { id: string; label: Key; stored: boolean; onSave: (key: string) => void }) {
  const [value, setValue] = useState('');
  return (
    <div className="gi web-key">
      <span className="tool-ic k-clay"><Icon name="key" /></span>
      <label className="gi-t" htmlFor={id}>
        <span className="trunc">{t(label)}</span>
        <small>{stored ? t('web.keySaved') : t('web.keyMissing')} · {t('web.keyNote')}</small>
      </label>
      <span className="web-key-in">
        <input id={id} className="input mono" type="password" autoComplete="off" value={value} placeholder={t('web.keyPlaceholder')} onChange={(e) => setValue(e.target.value)} />
        <button type="button" className="btn btn-secondary btn-sm" disabled={!value.trim()} onClick={() => { onSave(value.trim()); setValue(''); }}>{t('web.keySave')}</button>
        {stored && <button type="button" className="btn btn-ghost btn-sm" onClick={() => onSave('')}>{t('web.keyRemove')}</button>}
      </span>
    </div>
  );
}

export function Web() {
  const fail = useApp((s) => s.fail);
  const [web, setWeb] = useState<WebStatus | null>(null);
  const [loaded, setLoaded] = useState(false);
  useEffect(() => {
    transport.request({ type: 'GetWebSettings' }).then((r) => setWeb(r.web), () => undefined).finally(() => setLoaded(true));
  }, []);
  const save = (settings: WebSettings, keys: { brave_key?: string; tavily_key?: string } = {}) => {
    if (web) setWeb({ ...web, settings });
    transport.request({ type: 'SetWebSettings', settings, ...keys }).then((r) => setWeb(r.web), fail);
  };
  const s = web?.settings;
  const search: Search = s?.search_provider ?? 'off';
  return (
    <Page title="settings.web" note="web.lead">
      {web && s ? (
        <>
          <div className="caps glist-h first">{t('web.search')}</div>
          <div className="glist nest">
            <Choice<Search>
              icon="search"
              cat="k-moss"
              label={t('web.search')}
              note={t('web.searchNote')}
              value={search}
              options={SEARCH.map((o) => ({ id: o.id, label: t(o.label) }))}
              onChange={(v) => save({ ...s, search_provider: v === 'off' ? null : v })}
            />
            {search === 'venice' && (
              <div className="gi">
                <span className="tool-ic k-sea"><Icon name={web.venice_provider_id ? 'check' : 'alert'} /></span>
                <span className="gi-t"><span className="trunc">{t('web.search.venice')}</span><small>{web.venice_provider_id ? t('web.veniceNote') : t('web.veniceMissing')}</small></span>
              </div>
            )}
            {search === 'brave' && <KeyRow id="web-brave" label="web.braveKey" stored={web.has_brave_key} onSave={(key) => save(s, { brave_key: key })} />}
            {search === 'tavily' && <KeyRow id="web-tavily" label="web.tavilyKey" stored={web.has_tavily_key} onSave={(key) => save(s, { tavily_key: key })} />}
          </div>
          <div className="caps glist-h">{t('web.fetch')}</div>
          <div className="glist nest">
            <Toggle icon="shield" cat="k-rose" label={t('web.local')} note={t('web.localNote')} on={s.allow_local} onChange={(allow_local) => save({ ...s, allow_local })} />
          </div>
          <p className="xs t3 glist-note">{t('web.fetchLimits')}</p>
        </>
      ) : (
        loaded && <p className="xs t3 glist-note">{t('web.missing')}</p>
      )}
    </Page>
  );
}
