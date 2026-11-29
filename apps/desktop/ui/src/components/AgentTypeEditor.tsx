// A kind of subagent of the user's own: made and changed in Settings, Defaults, next to the
// list of kinds. Built-in kinds open in the same form, read only.
import { useEffect, useMemo, useState } from 'react';
import type { AgentType } from '@protocol/AgentType';
import type { RunTarget } from '@protocol/RunTarget';
import { transport } from '../transport';
import { t } from '../i18n';
import { allChoices, targetKey, type Choice } from '../lib/engines';
import { Icon, Modal } from './ui';

/** `null` uses the subagent default of Settings; `inherit` runs on what the parent runs on. */
export function typeTargetLabel(r: RunTarget | null): string {
  if (!r) return t('types.targetDefault');
  if (r.kind === 'inherit') return t('general.sameAsParent');
  return r.kind === 'henia' ? r.model : r.model ?? r.agent_id;
}

const DEFAULT_KEY = 'default';
const keyOf = (r: RunTarget | null) => (r ? (r.kind === 'agent' && r.model ? `agent:${r.agent_id}:${r.model}` : targetKey(r)) : DEFAULT_KEY);

/** Tool names from the field: `null`, the parent's tools, when it is empty. */
export function parseTools(text: string): string[] | null {
  const names = text.split(/[\s,]+/).filter(Boolean);
  return names.length ? [...new Set(names)] : null;
}

const EMPTY: AgentType = { name: '', description: '', instructions: '', target: null, tools: null, read_only: false, builtin: false };

/**
 * `initial` null makes a new kind. The name is the key the core stores a kind under, so
 * it stays as it is once saved: another name would make another kind.
 */
export function AgentTypeEditor({ initial, onClose, onSaved }: { initial: AgentType | null; onClose: () => void; onSaved: () => void }) {
  const editing = initial !== null;
  const locked = !!initial?.builtin;
  const [draft, setDraft] = useState<AgentType>(initial ?? EMPTY);
  const [tools, setTools] = useState((initial?.tools ?? []).join(', '));
  const [choices, setChoices] = useState<Choice[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  useEffect(() => {
    if (locked) return;
    let live = true;
    allChoices().then((c) => live && setChoices(c), () => live && setChoices([]));
    return () => {
      live = false;
    };
  }, [locked]);
  const targets = useMemo(() => {
    const list: { key: string; label: string; target: RunTarget | null }[] = [
      { key: DEFAULT_KEY, label: t('types.targetDefault'), target: null },
      { key: 'inherit', label: t('general.sameAsParent'), target: { kind: 'inherit' } },
      ...(choices ?? []).map((c) => ({ key: keyOf(c.target), label: c.label, target: c.target })),
    ];
    const current = keyOf(draft.target);
    if (!list.some((o) => o.key === current)) list.push({ key: current, label: typeTargetLabel(draft.target), target: draft.target });
    return list;
  }, [choices, draft.target]);
  const set = (patch: Partial<AgentType>) => setDraft((d) => ({ ...d, ...patch }));
  const save = async () => {
    setBusy(true);
    setError(null);
    try {
      await transport.request({ type: 'SaveAgentType', agent_type: { ...draft, name: draft.name.trim(), tools: parseTools(tools), builtin: false } });
      onSaved();
      onClose();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
      setBusy(false);
    }
  };
  const title = locked ? t('types.viewTitle', { name: draft.name }) : editing ? t('types.editTitle', { name: draft.name }) : t('types.newTitle');
  return (
    <Modal
      title={title}
      className="type-ed"
      onClose={onClose}
      footer={
        locked ? (
          <button type="button" className="btn btn-secondary btn-sm" data-autofocus onClick={onClose}>{t('common.close')}</button>
        ) : (
          <>
            <button type="button" className="btn btn-ghost btn-sm" onClick={onClose}>{t('copies.cancel')}</button>
            <button type="button" className="btn btn-primary btn-sm" disabled={busy || !draft.name.trim()} onClick={() => void save()}>{busy && <span className="spin" />}{t('types.save')}</button>
          </>
        )
      }
    >
      <div className="form-col">
        {locked && <p className="xs t3 type-ed-note"><Icon name="lock" size="sm" />{t('types.builtinNote')}</p>}
        <div className="grid g2">
          <label className="field">
            <span className="label">{t('types.name')}</span>
            <input className="input mono" value={draft.name} disabled={editing} placeholder={t('types.nameHint')} data-autofocus={editing ? undefined : true} onChange={(e) => set({ name: e.target.value })} />
          </label>
          <label className="field">
            <span className="label">{t('types.target')}</span>
            <select className="input" value={keyOf(draft.target)} disabled={locked} onChange={(e) => set({ target: targets.find((o) => o.key === e.target.value)?.target ?? null })}>
              {targets.map((o) => <option key={o.key} value={o.key}>{o.label}</option>)}
            </select>
          </label>
        </div>
        <label className="field">
          <span className="label">{t('types.description')}</span>
          <input className="input" value={draft.description} disabled={locked} data-autofocus={editing && !locked ? true : undefined} onChange={(e) => set({ description: e.target.value })} />
          <span className="hint">{t('types.descriptionNote')}</span>
        </label>
        <label className="field">
          <span className="label">{t('types.instructions')}</span>
          <textarea className="input" rows={5} value={draft.instructions} disabled={locked} placeholder={locked ? undefined : t('types.instructionsHint')} onChange={(e) => set({ instructions: e.target.value })} />
        </label>
        <label className="field">
          <span className="label">{t('types.tools')}</span>
          <input className="input mono" value={tools} disabled={locked} onChange={(e) => setTools(e.target.value)} />
          <span className="hint">{t('types.toolsNote')}</span>
        </label>
        <label className="cp-check">
          <input type="checkbox" className="cb-native" checked={draft.read_only} disabled={locked} onChange={(e) => set({ read_only: e.target.checked })} />
          <span>{t('types.readOnlyNote')}</span>
        </label>
        {error && (
          <div className="alert bad" role="alert">
            <Icon name="x" />
            <b className="grow mq-err">{error}</b>
          </div>
        )}
      </div>
    </Modal>
  );
}
