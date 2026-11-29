// Settings, General: when the history going to the model is replaced with a summary.
import { useEffect, useState } from 'react';
import type { CompactionSettings } from '../protocol/types';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t } from '../i18n';
import { fmtPercent, fmtTokens } from '../lib/format';
import { Choice, Toggle, useModelOptions } from '../components/rows';

const THRESHOLDS = [50, 60, 70, 80, 90, 95];
const WINDOWS = [8_000, 32_000, 64_000, 128_000, 200_000, 1_000_000];

export function CompactionGroup() {
  const fail = useApp((s) => s.fail);
  const options = useModelOptions();
  const [settings, setSettings] = useState<CompactionSettings | null>(null);
  const [loaded, setLoaded] = useState(false);
  useEffect(() => {
    transport.request({ type: 'GetCompactionSettings' }).then((r) => setSettings(r.settings), () => undefined).finally(() => setLoaded(true));
  }, []);
  const save = (next: CompactionSettings) => {
    setSettings(next);
    transport.request({ type: 'SetCompactionSettings', settings: next }).catch(fail);
  };
  if (!settings) return loaded ? <p className="xs t3 glist-note">{t('compaction.missing')}</p> : null;
  const model = settings.provider_id && settings.model ? `${settings.provider_id}|${settings.model}` : '';
  const kept = model && !options.some((o) => o.id === model) ? [{ id: model, label: settings.model ?? model }] : [];
  return (
    <>
      <div className="caps glist-h">{t('compaction.title')}</div>
      <div className="glist nest">
        <Toggle icon="layers" cat="k-acc" label={t('compaction.auto')} note={t('compaction.autoNote')} on={settings.enabled} onChange={(enabled) => save({ ...settings, enabled })} />
        <Choice
          icon="chart"
          cat="k-sea"
          label={t('compaction.threshold')}
          note={t('compaction.thresholdNote')}
          value={String(settings.threshold_percent)}
          options={[...new Set([...THRESHOLDS, settings.threshold_percent])].sort((a, b) => a - b).map((p) => ({ id: String(p), label: fmtPercent(p) }))}
          onChange={(v) => save({ ...settings, threshold_percent: Number(v) })}
        />
        <Choice
          icon="cpu"
          cat="k-sky"
          label={t('compaction.window')}
          note={t('compaction.windowNote')}
          value={String(settings.default_window)}
          options={[...new Set([...WINDOWS, settings.default_window])].sort((a, b) => a - b).map((w) => ({ id: String(w), label: fmtTokens(w) }))}
          onChange={(v) => save({ ...settings, default_window: Number(v) })}
        />
        <Choice
          icon="node"
          cat="k-plum"
          label={t('compaction.model')}
          note={t('compaction.modelNote')}
          value={model}
          options={[{ id: '', label: t('compaction.sameModel') }, ...kept, ...options]}
          onChange={(v) => {
            const [provider_id, name] = v ? v.split('|') : [null, null];
            save({ ...settings, provider_id, model: name });
          }}
        />
      </div>
    </>
  );
}
