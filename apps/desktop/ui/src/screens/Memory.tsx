// Long-term memory: the GAIM service, its state and sign-in, the tools agents get and the
// block it adds to the system prompt.
import { useApp } from '../state/store';
import { t } from '../i18n';
import { useMemory } from '../lib/memory';
import { Toggle } from '../components/rows';
import { Icon } from '../components/ui';
import { MemoryCard, MemoryUsageView } from '../components/MemoryCard';
import { onCard } from '../lib/card';
import { Page } from './Settings';

export function MemoryPage() {
  const status = useMemory((s) => s.status);
  const hasSession = useApp((s) => s.activeId !== null);
  const setView = useApp((s) => s.setView);
  const connected = status?.state === 'connected';
  return (
    <Page title="settings.memory" note="memory.note">
      <MemoryCard />
      {connected && status?.usage && <MemoryUsageView usage={status.usage} />}
      {status && connected && (
        <>
          <div className="caps glist-h">{t('memory.block')}</div>
          <div className="glist nest">
            <Toggle icon="eye" cat="k-acc" label={t('memory.block')} note={t('memory.blockNote')} on={status.in_prompt} onChange={(on) => void useMemory.getState().setInPrompt(on)} />
            <div className={hasSession ? 'gi clk' : 'gi'} onClick={onCard(hasSession ? () => setView('prompt') : undefined)}>
              <span className="tool-ic k-sea"><Icon name="file" /></span>
              <span className="gi-t"><span className="trunc">{t('memory.editWhere')}</span>{!hasSession && <small>{t('memory.needsSession')}</small>}</span>
              <button type="button" className="btn btn-secondary btn-sm mem-prompt" disabled={!hasSession} onClick={() => setView('prompt')}><Icon name="arrow" size="sm" />{t('memory.openPrompt')}</button>
            </div>
          </div>
          <div className="caps glist-h">{t('memory.tools')}</div>
          <div className="glist nest">
            {status.tools.map((x) => (
              <div key={x.name} className="gi">
                <span className="tool-ic k-plum"><Icon name="node" /></span>
                <span className="gi-t"><span className="row gap-1"><span className="mono trunc">{x.name}</span>{x.read_only && <span className="badge sq">{t('mcp.readOnly')}</span>}</span><small className="trunc">{x.description}</small></span>
                <span />
              </div>
            ))}
          </div>
        </>
      )}
      {status && (
        <>
          <div className="caps glist-h">{t('memory.server')}</div>
          <div className="glist nest">
            <div className="gi">
              <span className="tool-ic k-sky"><Icon name="globe" /></span>
              <span className="gi-t"><span className="mono trunc">{status.url}</span><small>{t('memory.agents')}</small></span>
              <span />
            </div>
          </div>
        </>
      )}
    </Page>
  );
}
