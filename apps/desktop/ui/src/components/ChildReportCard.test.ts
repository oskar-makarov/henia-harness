import { describe, expect, it, vi } from 'vitest';
import { renderToStaticMarkup } from 'react-dom/server';
import { ChildReportCard } from './ChildReportCard';
import { t } from '../i18n';

const { open } = vi.hoisted(() => ({ open: vi.fn() }));
vi.mock('../state/store', () => ({ useApp: { getState: () => ({ open }) } }));
vi.mock('./ui', () => ({ Icon: () => null }));

describe('child report card', () => {
  it('does not present historical report status as current agent activity', () => {
    const report = { kind: 'child_report', child_session_id: 'child', title: 'Old progress', status: 'running' } as const;
    const html = renderToStaticMarkup(ChildReportCard({ report, text: 'Report body' }));
    expect(html).not.toContain(t('status.running'));
    expect(html).not.toContain('reins');
    expect(html).toContain('Report body');
  });
  it('starts collapsed, escapes task data and opens the existing child', () => {
    const report = { kind: 'child_report', child_session_id: 'child-id', title: 'Build tests', status: 'error' } as const;
    const element = ChildReportCard({ report, text: '<script>task data</script>' });
    const html = renderToStaticMarkup(element);
    expect(html).toContain('<details>');
    expect(html).not.toContain('<details open');
    expect(html).toContain('Build tests');
    expect(html).toContain('&lt;script&gt;task data&lt;/script&gt;');
    expect(html).not.toContain('msg-u');
    element.props.children[1].props.onClick();
    expect(open).toHaveBeenCalledWith('child-id');
  });
});
