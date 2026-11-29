// The state of an MCP server in one badge: connected, connecting, waiting for sign-in, failed or off.
import type { McpServer } from '@protocol/McpServer';
import { t } from '../i18n';
import { Icon } from './ui';

export function McpStatusBadge({ s }: { s: McpServer }) {
  if (s.status === 'connected') return <span className="badge ok"><span className="dot" />{t('mcp.status.connected')}</span>;
  if (s.status === 'connecting') return <span className="badge run"><span className="spin" />{t('mcp.status.connecting')}</span>;
  if (s.status === 'needs_login') return <span className="badge wait"><Icon name="key" />{t('mcp.status.needs_login')}</span>;
  if (s.status === 'failed') return <span className="badge bad"><Icon name="alert" />{t('mcp.status.failed')}</span>;
  return <span className="badge">{t('mcp.status.disabled')}</span>;
}
