// The main window's side of Quick Entry: answers with what the quick window shows, and
// sends its prompt into a new or the last session, then comes to the front.
import { listed, useApp } from '../state/store';
import { shell } from '../lib/shell';
import { isDesktop } from '../transport';
import { useScale } from '../lib/scale';
import { QUICK_HELLO, QUICK_STATE, QUICK_SUBMIT, type QuickState, type QuickSubmit } from './protocol';

/** What the quick window needs, from the app state. */
export function quickState(): QuickState {
  const s = useApp.getState();
  const sessions = s.summaries.filter((x) => x.kind !== 'subagent' && listed(x));
  const last = sessions.find((x) => x.id === s.activeId) ?? sessions[0] ?? null;
  return {
    theme: s.theme,
    scale: useScale.getState().scale,
    last: last ? { id: last.id, title: last.title } : null,
    project: s.projectPath || null,
    models: s.providers.flatMap((p) => (s.models[p.id] ?? []).filter((m) => !s.shown[p.id] || s.shown[p.id].includes(m.id)).map((m) => ({ provider_id: p.id, provider: p.name, model: m.id }))),
    model: s.defaultModel,
  };
}

/** Sends the prompt where the quick window said; resolves with the session it went to. */
export async function deliver(q: QuickSubmit): Promise<string | null> {
  const s = useApp.getState();
  let id: string | null;
  if (q.target === 'last') {
    id = quickState().last?.id ?? null;
    if (!id) return null;
    await s.open(id);
  } else {
    id = await s.newSession();
    if (!id) return null;
    if (q.model) useApp.getState().setModel(q.model.provider_id, q.model.model);
  }
  useApp.getState().send(q.text);
  return id;
}

let installed = false;

export function installQuickHost() {
  if (installed || !isDesktop) return;
  installed = true;
  void (async () => {
    const { listen, emitTo } = await import('@tauri-apps/api/event');
    await listen(QUICK_HELLO, () => void emitTo('quick', QUICK_STATE, quickState()));
    await listen<QuickSubmit>(QUICK_SUBMIT, (e) => {
      void shell?.show();
      void deliver(e.payload).catch(useApp.getState().fail);
    });
  })();
}
