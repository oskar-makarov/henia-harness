import type { ChildReport } from '../lib/childReport';
import { useApp } from '../state/store';
import { t } from '../i18n';
import { Icon } from './ui';

/** Task data stays collapsed; it never gets the user's message actions. */
export function ChildReportCard({ report, text }: { report: ChildReport; text: string }) {
  return (
    <div className="compacted child-report" role="note">
      <details>
        <summary className="live compacted-h">
          <Icon name="right" size="sm" />
          <span className="trunc"><b>{t('childReport.title')}</b>: {report.title}</span>
        </summary>
        <div className="compacted-b"><pre>{text}</pre></div>
      </details>
      <button type="button" className="btn btn-ghost btn-sm" onClick={() => void useApp.getState().open(report.child_session_id)}>
        <Icon name="right" size="sm" />{t('review.openSession')}
      </button>
    </div>
  );
}
