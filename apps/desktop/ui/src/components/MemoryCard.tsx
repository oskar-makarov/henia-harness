// Long-term memory at a glance: what it is, where it lives, its state and the one action
// that fits it. Shared by the first run and Settings, Memory.
import { useEffect } from 'react';
import type { MemoryState } from '@protocol/MemoryState';
import type { MemoryUsage } from '@protocol/MemoryUsage';
import { t } from '../i18n';
import { cx } from '../lib/format';
import { shell } from '../lib/shell';
import { useMemory, usageLevel } from '../lib/memory';
import { onCard } from '../lib/card';
import { Icon } from './ui';
import { localControlsAvailable } from '../lib/availability';

export function MemoryBadge({ state }: { state: MemoryState }) {
  if (state === 'connected') return <span className="badge ok"><span className="dot" />{t('memory.state.connected')}</span>;
  if (state === 'signing_in') return <span className="badge run"><span className="spin" />{t('memory.state.signing_in')}</span>;
  if (state === 'expired') return <span className="badge wait"><Icon name="key" />{t('memory.state.expired')}</span>;
  if (state === 'error') return <span className="badge bad"><Icon name="alert" />{t('memory.state.error')}</span>;
  return <span className="badge">{t('memory.state.off')}</span>;
}

export const openUrl = (url: string) => (shell ? void shell.openUrl(url) : void window.open(url, '_blank', 'noopener'));

/** What memory is, where it lives, its state and the one action that fits it. */
export function MemoryCard() {
  const status = useMemory((s) => s.status);
  const error = useMemory((s) => s.error);
  const { load, enable, reconnect, disable } = useMemory.getState();
  useEffect(() => {
    void load();
  }, [load]);
  if (!status) {
    return error ? <div className="alert nest warn"><Icon name="alert" /><div className="grow"><b>{t('memory.unavailable', { message: error })}</b></div></div> : <div className="skel w55" />;
  }
  const s = status.state;
  // A card with one action takes it on a click anywhere; Disconnect is never that action.
  const only = s === 'off' ? enable : s === 'expired' || s === 'error' ? reconnect : undefined;
  return (
    <div className={cx('mem-card nest', s === 'connected' && 'on', s === 'error' && 'is-bad', only && 'clk')} onClick={onCard(only && (() => void only()))}>
      <div className="mem-h">
        <span className="tool-ic k-plum"><Icon name="memory" /></span>
        <span className="gi-t"><span className="med">{t('memory.title')}</span><small>{t('memory.what')}</small></span>
        <MemoryBadge state={s} />
      </div>
      <p className="mem-where"><Icon name="lock" size="sm" />{t('memory.where')}</p>
      {s === 'signing_in' && (
        <p className="mem-line xs t2"><span className="spin" />{t('memory.signingIn')}</p>
      )}
      {s === 'expired' && <p className="mem-line xs warnc"><Icon name="key" size="sm" />{t('memory.expiredNote')}</p>}
      {s === 'error' && (
        <div className="alert nest bad"><Icon name="alert" /><div className="grow"><b>{t('memory.errorTitle')}</b>{status.error && <pre className="xs">{status.error}</pre>}</div></div>
      )}
      {s === 'connected' && <p className="mem-line xs add"><Icon name="check" size="sm" />{t('memory.connected')}</p>}
      {error && <p className="mem-line xs del"><Icon name="alert" size="sm" />{error}</p>}
      <div className="mem-f">
        {s === 'signing_in' && status.sign_in_url && <button type="button" className="btn btn-ghost btn-sm" onClick={() => openUrl(status.sign_in_url!)}><Icon name="ext" size="sm" />{t('memory.openSignIn')}</button>}
        <span className="grow" />
        {(s === 'connected' || s === 'expired' || s === 'signing_in') && <button type="button" className="btn btn-ghost btn-sm" onClick={() => void disable()}>{t('memory.disconnect')}</button>}
        {s === 'off' && <button type="button" className="btn btn-primary btn-sm" onClick={() => void enable()}><Icon name="plug" size="sm" />{t('memory.connect')}</button>}
        {s === 'error' && <button type="button" className="btn btn-secondary btn-sm" onClick={() => void reconnect()}><Icon name="refresh" size="sm" />{t('memory.retry')}</button>}
        {s === 'expired' && <button type="button" className="btn btn-primary btn-sm" onClick={() => void reconnect()}><Icon name="key" size="sm" />{t('memory.signInAgain')}</button>}
      </div>
    </div>
  );
}

/** The records of the plan and its limit, with a thin bar and the way to a bigger plan. */
export function MemoryUsageView({ usage }: { usage: MemoryUsage }) {
  const level = usageLevel(usage);
  const limit = usage.records_limit;
  const share = limit ? Math.min(1, usage.records_used / limit) : 0;
  const upgrade = limit !== null && usage.upgrade_url;
  return (
    <div className={cx('mem-usage nest', level !== 'ok' && `is-${level}`)}>
      <div className="mem-usage-h">
        <span className="tool-ic k-sea"><Icon name="chart" /></span>
        <span className="gi-t">
          <span className="tnum">{limit !== null ? t('memory.usage', { used: usage.records_used, limit }) : t('memory.usageCount', { count: usage.records_used })}{usage.plan_name && <span className="t3"> · {usage.plan_name}</span>}</span>
          {level === 'near' && <small className="warnc">{t('memory.nearNote')}</small>}
        </span>
        {upgrade && level !== 'full' && <button type="button" className="btn btn-ghost btn-sm" onClick={() => openUrl(usage.upgrade_url!)}>{t('memory.upgrade')}<Icon name="ext" size="sm" /></button>}
      </div>
      {limit !== null && (
        <div className={cx('bar-p', level === 'near' && 'warn', level === 'full' && 'bad')} role="progressbar" aria-label={t('memory.usageLabel')} aria-valuemin={0} aria-valuemax={limit} aria-valuenow={Math.min(usage.records_used, limit)}>
          <i style={{ width: `${share * 100}%` }} />
        </div>
      )}
      {level === 'full' && (
        <div className="alert nest bad">
          <Icon name="alert" />
          <div className="grow"><b>{t('memory.fullTitle')}</b><p className="xs">{t('memory.fullText')}</p></div>
          {usage.upgrade_url && <button type="button" className="btn btn-primary btn-sm" onClick={() => openUrl(usage.upgrade_url!)}>{t('memory.upgrade')}<Icon name="ext" size="sm" /></button>}
        </div>
      )}
    </div>
  );
}

/** One quiet line at the end of the feed while memory is nearly or completely full. */
export function MemoryFeedLine() {
  const usage = useMemory((s) => (s.status?.state === 'connected' ? (s.status.usage ?? null) : null));
  useEffect(() => {
    if (localControlsAvailable() && !useMemory.getState().status) void useMemory.getState().load();
  }, []);
  if (!usage) return null;
  const level = usageLevel(usage);
  if (level === 'ok') return null;
  return (
    <div className="fi">
      <div className="live bud-notice mem-notice" role="note">
        <Icon name="memory" size="sm" />
        <span className="trunc">{level === 'full' ? t('memory.feedFull') : t('memory.feedNear', { used: usage.records_used, limit: usage.records_limit ?? 0 })}</span>
      </div>
    </div>
  );
}
