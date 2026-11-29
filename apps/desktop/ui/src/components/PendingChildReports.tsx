import { t, type Key } from '../i18n';
import { queuedChildReport } from '../lib/childReport';
import type { SessionState } from '../state/reducer';
import type { QueueState } from '../state/view';
import { ChildReportCard } from './ChildReportCard';

const STATUS: Record<QueueState, Key> = { queued: 'queue.state.queued', sending: 'queue.state.sending', delivered: 'queue.state.delivered' };

/** Полные pending reports показываются только внутри свернутых Actions. */
export function PendingChildReports({ reports }: { reports: SessionState['queued'] }) {
  const pending = reports.flatMap((input) => {
    const report = queuedChildReport(input);
    return report && input.state !== 'delivered' ? [{ input, report }] : [];
  });
  if (!pending.length) return null;
  return (
    <div className="pending-child-reports-list" role="list" aria-label={t('childReport.title')}>
      {pending.map(({ input, report }) => (
        <div role="listitem" key={input.queue_id}>
          <ChildReportCard report={report} text={input.text} />
          <span className="xs t3">{t(STATUS[input.state])}</span>
        </div>
      ))}
    </div>
  );
}
