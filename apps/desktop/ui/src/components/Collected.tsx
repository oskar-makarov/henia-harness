// The list of everything usage data may hold and what it never holds, built from the schema.
// Shared by the question of the first run and Settings, Privacy.
import { t } from '../i18n';
import { collectedGroups, neverCollected, type CollectedItem, type TelemetrySchema } from '../lib/collected';
import { Icon } from './ui';

/** One event of the list: what it says, and its values on demand. */
function Item({ item, schema }: { item: CollectedItem; schema: TelemetrySchema }) {
  return (
    <details className="gi col-item">
      <summary className="col-sum">
        <span className="gi-t"><span>{item.name === 'envelope' ? t('privacy.envelope') : item.about}</span><small className="mono">{!['envelope', 'event', 'support', 'past'].includes(item.name) && `${item.name} · `}{t('privacy.values', { count: item.values.length })}</small></span>
        <Icon name="down" size="sm" className="col-chev" />
      </summary>
      <dl className="col-vals">
        {item.values.map((v) => (
          <div key={v.name} className="col-val">
            <dt className="mono">{v.name}</dt>
            <dd>
              <span>{v.about}</span>
              <small className="t3">{schema.types[v.type] ?? v.type}</small>
              {v.values.length > 0 && <span className="col-enum" aria-label={t('privacy.oneOf')}>{v.values.map((x) => <span key={x} className="chip mono">{x}</span>)}</span>}
            </dd>
          </div>
        ))}
      </dl>
    </details>
  );
}

/** Everything Henia may send, grouped, and what it never sends. Built from the schema alone. */
export function CollectedList({ schema }: { schema: TelemetrySchema }) {
  return (
    <div className="stack col-list">
      <p className="xs t2 col-about">{t('privacy.listIntro')}</p>
      <NeverList schema={schema} />
      {collectedGroups(schema).map((g) => (
        <div key={g.id}>
          <div className="caps glist-h">{t(g.title)}</div>
          <div className="glist nest">{g.items.map((it) => <Item key={it.name} item={it} schema={schema} />)}</div>
        </div>
      ))}
    </div>
  );
}

export function NeverList({ schema }: { schema: TelemetrySchema }) {
  return (
    <div className="never nest">
      <div className="row gap-2"><span className="tool-ic k-moss"><Icon name="shield" /></span><span className="gi-t"><b>{t('privacy.never')}</b><small>{schema.never_about ?? t('privacy.neverNote')}</small></span></div>
      <ul>{neverCollected(schema).map((n) => <li key={n}><Icon name="x" size="sm" />{n}</li>)}</ul>
    </div>
  );
}
