// "Open preview" on a code block: finds its artifact version and shows the Preview tab.
import { useApp } from '../state/store';
import { collectArtifacts, usePreview } from './artifacts';

export function openPreview(source: string) {
  const { activeId, sessions, setPanel } = useApp.getState();
  const items = activeId ? sessions[activeId]?.items : undefined;
  const artifacts = collectArtifacts(items ?? []);
  for (const a of artifacts) {
    const index = a.versions.map((v) => v.source).lastIndexOf(source);
    if (index >= 0) {
      usePreview.getState().show(a.key, index);
      break;
    }
  }
  setPanel(true, 'preview');
}
