// How tool calls reach a provider's models: native function calling, or written as text.
import { useEffect, useState } from 'react';
import type { ProviderInfo, ToolCallMode, ToolCallModeRule } from '../protocol/types';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t, type Key } from '../i18n';
import { Choice } from './rows';

const MODES: { id: ToolCallMode; label: Key }[] = [
  { id: 'auto', label: 'toolMode.auto' },
  { id: 'native', label: 'toolMode.native' },
  { id: 'text', label: 'toolMode.text' },
];

export function ToolModeRow({ provider }: { provider: ProviderInfo }) {
  const fail = useApp((s) => s.fail);
  const [rules, setRules] = useState<ToolCallModeRule[] | null>(null);
  useEffect(() => {
    transport.request({ type: 'GetToolCallModes' }).then((r) => setRules(r.modes), () => undefined);
  }, []);
  if (!rules) return null;
  const mode = rules.find((r) => r.provider_id === provider.id && r.model === null)?.mode ?? 'auto';
  const set = (next: ToolCallMode) => {
    transport.request({ type: 'SetToolCallMode', provider_id: provider.id, model: null, mode: next === 'auto' ? null : next }).then((r) => setRules(r.modes), fail);
  };
  return (
    <>
      <div className="subh"><span className="semi">{t('toolMode.title')}</span><span className="xs t3 trunc">{t('toolMode.note')}</span></div>
      <div className="glist nest">
        <Choice<ToolCallMode> icon="term" cat="k-sea" label={t('toolMode.title')} note={t('toolMode.autoNote')} value={mode} options={MODES.map((m) => ({ id: m.id, label: t(m.label) }))} onChange={set} />
      </div>
    </>
  );
}
