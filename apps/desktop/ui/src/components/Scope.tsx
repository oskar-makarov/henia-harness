// The task scope of a session: which files it may change and how many lines. Set from the
// permission menu of the composer, the palette or /scope; a quiet marker shows it is on.
import { useState } from 'react';
import { create } from 'zustand';
import type { TaskScope } from '@protocol/TaskScope';
import { useActive, useApp } from '../state/store';
import { transport } from '../transport';
import { t } from '../i18n';
import { Icon, Modal } from './ui';

export const useScopeDialog = create<{ open: boolean }>(() => ({ open: false }));
export const openScope = () => useScopeDialog.setState({ open: true });

/** Sets the scope of the active session; `null` removes it. */
export async function setScope(scope: TaskScope | null) {
  const { activeId, fail } = useApp.getState();
  if (!activeId) return;
  await transport.request({ type: 'SetSessionScope', session_id: activeId, scope }).catch(fail);
}

/** `/scope src/** docs/*.md 200`, `/scope 150`, `/scope off`. Keeps what the text leaves out. */
export function parseScope(arg: string, current: TaskScope | null): TaskScope | null {
  const words = arg.trim().split(/\s+/).filter(Boolean);
  if (words.length === 1 && ['off', 'none', 'clear'].includes(words[0].toLowerCase())) return null;
  const lines = words.find((w) => /^\d+$/.test(w));
  const globs = words.filter((w) => !/^\d+$/.test(w));
  return {
    globs: globs.length ? globs : (current?.globs ?? []),
    max_changed_lines: lines ? Number(lines) : (current?.max_changed_lines ?? null),
    changed_lines: current?.changed_lines ?? 0,
  };
}

export function ScopeDialog() {
  const open = useScopeDialog((s) => s.open);
  const scope = useActive((s) => s.summary.scope) ?? null;
  if (!open) return null;
  return <ScopeForm scope={scope} onClose={() => useScopeDialog.setState({ open: false })} />;
}

function ScopeForm({ scope, onClose }: { scope: TaskScope | null; onClose: () => void }) {
  const [globs, setGlobs] = useState((scope?.globs ?? []).join('\n'));
  const [lines, setLines] = useState(scope?.max_changed_lines != null ? String(scope.max_changed_lines) : '');
  const save = () => {
    const list = globs.split('\n').map((g) => g.trim()).filter(Boolean);
    const max = lines.trim() ? Math.max(1, Number(lines) || 0) : null;
    void setScope({ globs: list, max_changed_lines: max, changed_lines: scope?.changed_lines ?? 0 });
    onClose();
  };
  return (
    <Modal
      title={t('scope.title')}
      onClose={onClose}
      footer={
        <>
          {scope && (
            <button type="button" className="btn btn-ghost btn-sm" onClick={() => { void setScope(null); onClose(); }}>
              {t('scope.remove')}
            </button>
          )}
          <span className="grow" />
          <button type="button" className="btn btn-primary btn-sm" onClick={save}>{t('scope.set')}</button>
        </>
      }
    >
      <div className="scope-form">
        <p className="xs t3">{t('scope.note')}</p>
        <label className="field">
          <span className="label">{t('scope.globs')}</span>
          <textarea className="input mono" rows={4} value={globs} placeholder={t('scope.globsHint')} onChange={(e) => setGlobs(e.target.value)} />
          <small className="t3">{t('scope.globsNote')}</small>
        </label>
        <label className="field">
          <span className="label">{t('scope.lines')}</span>
          <input className="input num" inputMode="numeric" value={lines} placeholder={t('scope.linesHint')} onChange={(e) => setLines(e.target.value.replace(/\D/g, ''))} />
          {scope && <small className="t3">{t('scope.used', { used: scope.changed_lines })}</small>}
        </label>
      </div>
    </Modal>
  );
}

/** The quiet marker next to the composer's controls, only while a scope is set. */
export function ScopeChip() {
  const scope = useActive((s) => s.summary.scope) ?? null;
  if (!scope) return null;
  const files = scope.globs.length ? scope.globs.join(', ') : t('scope.anyFile');
  const lines = scope.max_changed_lines != null ? t('scope.chipLines', { used: scope.changed_lines, limit: scope.max_changed_lines }) : null;
  const label = [t('scope.chip', { globs: files }), lines].filter(Boolean).join(' · ');
  return (
    <button type="button" className="scope-chip" aria-label={label} data-tip={label} onClick={openScope}>
      <Icon name="square" size="sm" />
      {/* Quiet and short: the lines when there is a limit, else the files; the rest in the tip. */}
      {lines ? <span className="num">{scope.changed_lines}/{scope.max_changed_lines}</span> : <span className="trunc mono">{files}</span>}
    </button>
  );
}
