import { useCallback, useEffect, useState } from 'react';
import type { ProviderInfo, ProviderKind } from '../protocol/types';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t } from '../i18n';
import { coreText } from '../i18n/core';
import { cx, fmtDuration, fmtNumber } from '../lib/format';
import { ModelPicker } from '../components/ModelPicker';
import { ProviderSpend } from '../components/Spend';
import { Icon, IconButton } from '../components/ui';
import { Choice, Toggle, useModelOptions } from '../components/rows';
import type { GenerationSettings } from '@protocol/GenerationSettings';
import { ToolModeRow } from '../components/ToolMode';

/** The model roles row in the provider list. */
const ROLES = '__roles';
const CATS = ['k-acc', 'k-sea', 'k-clay', 'k-plum', 'k-sky', 'k-moss'];
const initials = (name: string) => name.replace(/[^A-Za-z0-9 ]/g, '').split(/\s+/).map((w) => w[0]).join('').slice(0, 2).toUpperCase() || '?';
const kindName = (kind: ProviderKind) => (kind === 'venice' ? t('provider.kind.venice') : t('provider.kind.compatible'));

function Models({ provider }: { provider: ProviderInfo }) {
  const loaded = useApp((s) => s.models[provider.id] !== undefined);
  const { loadModels, fail } = useApp.getState();
  const [loading, setLoading] = useState(false);
  const check = useCallback(() => {
    setLoading(true);
    loadModels(provider.id, true)
      .catch(fail)
      .finally(() => setLoading(false));
  }, [provider.id, loadModels, fail]);
  // The list loads by itself once the provider can answer: a key is stored, or none is needed.
  const ready = provider.has_api_key || provider.kind !== 'venice';
  useEffect(() => {
    // A failed automatic load stays quiet: Check models shows the error.
    if (ready && !loaded) loadModels(provider.id).catch(() => undefined);
  }, [ready, loaded, provider.id, loadModels]);
  return (
    <>
      <div className="subh"><span className="semi">{t('provider.models')}</span><span className="xs t3 trunc">{t('provider.modelsNote')}</span></div>
      <ModelPicker providerId={provider.id} loading={loading} onCheck={check} />
    </>
  );
}

type Test = { state: 'idle' } | { state: 'running' } | { state: 'done'; ok: boolean; message: string; ms: number; count: number };

function Form({ provider, onSaved }: { provider: ProviderInfo | null; onSaved: (p: ProviderInfo) => void }) {
  const [name, setName] = useState(provider?.name ?? t('provider.new'));
  const [kind, setKind] = useState<ProviderKind>(provider?.kind ?? 'openai_compatible');
  const [url, setUrl] = useState(provider?.base_url ?? 'http://localhost:11434/v1');
  const [key, setKey] = useState('');
  const [reveal, setReveal] = useState(false);
  const [test, setTest] = useState<Test>({ state: 'idle' });
  const { loadModels, fail } = useApp.getState();
  const urlError = /^https?:\/\/\S+$/.test(url) ? '' : t('provider.urlError');
  const dirty = !provider || name !== provider.name || url !== provider.base_url || kind !== provider.kind || key !== '';

  const save = async (): Promise<ProviderInfo | null> => {
    try {
      const { provider: saved } = await transport.request({
        type: 'SaveProvider',
        provider: { id: provider?.id ?? null, name: name.trim(), kind, base_url: url, api_key: key.trim() ? key.trim() : null, role: 'chat' },
      });
      setKey('');
      onSaved(saved);
      return saved;
    } catch (error) {
      fail(error);
      return null;
    }
  };

  const runTest = async () => {
    setTest({ state: 'running' });
    const saved = dirty ? await save() : provider;
    if (!saved) return setTest({ state: 'idle' });
    const started = performance.now();
    const result = await transport.request({ type: 'TestProvider', provider_id: saved.id }).catch((e: Error) => ({ ok: false, message: e.message }));
    const ms = Math.round(performance.now() - started);
    const count = result.ok ? (await loadModels(saved.id, true).catch(() => [])).length : 0;
    setTest({ state: 'done', ok: result.ok, message: result.message, ms, count });
  };

  return (
    <div className="form">
      <div className="grid g2">
        <label className="field"><span className="label">{t('provider.name')}</span><input className="input" value={name} onChange={(e) => setName(e.target.value)} /></label>
        <div className="field">
          <span className="label">{t('provider.format')}</span>
          <div className="seg" role="group" aria-label={t('provider.format')}>
            <button type="button" className={cx(kind === 'venice' && 'on')} aria-pressed={kind === 'venice'} onClick={() => setKind('venice')}>{t('provider.kind.venice')}</button>
            <button type="button" className={cx(kind === 'openai_compatible' && 'on')} aria-pressed={kind === 'openai_compatible'} onClick={() => setKind('openai_compatible')}>{t('provider.kind.compatible')}</button>
          </div>
        </div>
      </div>
      <label className="field">
        <span className="label">{t('provider.url')}</span>
        <input className={cx('input mono', urlError && 'is-error')} value={url} onChange={(e) => setUrl(e.target.value)} spellCheck={false} />
        <span className={cx('hint', urlError && 'err')}>{urlError || t('provider.urlHint')}</span>
      </label>
      <div className="field">
        <label className="label" htmlFor="provider-key">{t('provider.key')}</label>
        <span className="in-wrap">
          <Icon name="key" size="sm" />
          <input
            id="provider-key"
            className="input mono has-trail"
            type={reveal ? 'text' : 'password'}
            autoComplete="off"
            spellCheck={false}
            value={key}
            placeholder={provider?.has_api_key ? t('provider.keyStoredReplace') : t('provider.keyNone')}
            onChange={(e) => setKey(e.target.value)}
          />
          <span className="trail"><IconButton small label={reveal ? t('provider.keyHide') : t('provider.keyShow')} icon="eye" pressed={reveal} onClick={() => setReveal(!reveal)} /></span>
        </span>
        <span className="hint row"><Icon name="lock" size="sm" />{t('provider.keyHint')}</span>
      </div>

      {kind === 'venice' && (
        <div className="glist nest">
          <div className="gi">
            <span className="tool-ic k-ok"><Icon name="eye" /></span>
            <span>{t('provider.veniceOff')}<small>{t('provider.veniceOffNote', { body: provider?.extra_body ?? 'include_venice_system_prompt: false' })}</small></span>
            <span className="val"><Icon name="lock" />{t('provider.always')}</span>
          </div>
        </div>
      )}

      {(kind === 'anthropic' || /\/\/api\.anthropic\.com/i.test(url)) && (
        <div className="alert nest" role="note"><Icon name="info" /><div className="grow"><b>{t('provider.anthropicCache')}</b><p>{t('provider.anthropicCacheNote')}</p></div></div>
      )}

      <div className="row test-row">
        {test.state === 'done' && test.ok ? (
          <div className="stats three grow">
            <div className="stat k-ok"><b>{fmtDuration(test.ms)}</b><span>{t('provider.works')}</span></div>
            <div className="stat k-sky"><b>{fmtNumber(test.count)}</b><span>{t('provider.modelsFound')}</span></div>
            <div className="stat k-plum"><b>{provider?.has_api_key ? t('provider.stored') : t('provider.none')}</b><span>{t('provider.key')}</span></div>
          </div>
        ) : test.state === 'done' ? (
          <div className="alert nest bad grow" role="alert"><Icon name="alert" /><div className="grow"><b>{t('provider.failed')}</b><p>{coreText(test.message)}</p></div></div>
        ) : (
          <span className="xs t3 grow">{test.state === 'running' ? t('provider.testing') : t('provider.testHint')}</span>
        )}
        <button type="button" className={cx('btn btn-secondary', test.state === 'running' && 'is-loading')} disabled={!!urlError} onClick={() => void runTest()}>
          {test.state === 'running' ? <span className="spin" /> : <Icon name="refresh" />}
          {test.state === 'running' ? t('provider.testRunning') : test.state === 'done' ? t('provider.testAgain') : t('provider.test')}
        </button>
        <button type="button" className="btn btn-primary" disabled={!dirty || !!urlError || !name.trim()} onClick={() => void save()}>{t('provider.save')}</button>
      </div>
    </div>
  );
}

/** Which model does which job: agent work in new sessions, and image generation. */
function Roles() {
  const fail = useApp((s) => s.fail);
  const defaultModel = useApp((s) => s.defaultModel);
  const options = useModelOptions();
  const [gen, setGen] = useState<GenerationSettings | null>(null);
  useEffect(() => {
    transport.request({ type: 'GetGenerationSettings' }).then((r) => setGen(r.settings), () => undefined);
  }, []);
  const agent = defaultModel ? `${defaultModel.provider_id}|${defaultModel.model}` : '';
  const genVenice = useApp((s) => s.providers.find((p) => p.id === gen?.provider_id)?.kind === 'venice');
  const generation = gen?.provider_id && gen.model ? `${gen.provider_id}|${gen.model}` : '';
  const keep = (id: string, label: string | null | undefined) => (id && !options.some((o) => o.id === id) ? [{ id, label: label ?? id }] : []);
  const setGeneration = (v: string) => {
    const [provider_id, model] = v ? v.split('|') : [null, null];
    const next = { ...gen, provider_id, model };
    setGen(next);
    transport.request({ type: 'SetGenerationSettings', settings: next }).catch(fail);
  };
  return (
    <div className="stackg set-page">
      <div className="scr-h island nest"><div className="grow trunc-box"><h4 className="trunc">{t('roles.title')}</h4><p className="trunc">{t('roles.note')}</p></div></div>
      <div className="scr-b island nest inset scroll">
        <div className="set-in">
          <div className="glist nest">
            <Choice icon="term" cat="k-acc" label={t('roles.agent')} note={t('roles.agentNote')} value={agent} options={[...(options.length ? [] : [{ id: '', label: t('setup.runsOnNone') }]), ...keep(agent, defaultModel?.model), ...options]} onChange={(v) => { const [p, m] = v.split('|'); if (m) useApp.getState().setDefaultModel(p, m); }} />
            {gen && <Choice icon="image" cat="k-rose" label={t('roles.generation')} note={t('roles.generationNote')} value={generation} options={[{ id: '', label: t('roles.generationNone') }, ...keep(generation, gen.model), ...options]} onChange={setGeneration} />}
            {gen && genVenice && <Toggle icon="eye" cat="k-plum" label={t('roles.safeMode')} note={t('roles.safeModeNote')} on={gen.venice_safe_mode ?? true} onChange={(on) => { const next = { ...gen, venice_safe_mode: on }; setGen(next); transport.request({ type: 'SetGenerationSettings', settings: next }).catch(fail); }} />}
          </div>
        </div>
      </div>
    </div>
  );
}

export function Providers() {
  const providers = useApp((s) => s.providers);
  const { loadProviders, fail } = useApp.getState();
  const [selected, setSelected] = useState<string | null>(null);
  const [adding, setAdding] = useState(false);
  useEffect(() => {
    loadProviders().catch(fail);
  }, [loadProviders, fail]);
  const roles = selected === ROLES && !adding;
  const provider = adding ? null : (providers.find((p) => p.id === selected) ?? providers[0] ?? null);

  return (
    <div className="split">
      <div className="split-n island nest">
        <div className="caps">{t('settings.providers')}</div>
        {providers.map((p, i) => (
          <button key={p.id} type="button" className={cx('prow', !roles && p === provider && 'on')} aria-current={(!roles && p === provider) || undefined} onClick={() => { setAdding(false); setSelected(p.id); }}>
            <span className={cx('mono-t', CATS[i % CATS.length])}>{initials(p.name)}</span>
            <span className="grow"><span className="med trunc">{p.name}</span><small className="trunc">{t('provider.rowNote', { key: p.has_api_key ? t('provider.keyStored') : t('provider.noKey'), kind: kindName(p.kind) })}</small></span>
            <span className={cx('dot', !p.has_api_key && 'off')} role="img" aria-label={p.has_api_key ? t('provider.keyStored') : t('provider.noKey')} />
          </button>
        ))}
        <button type="button" className={cx('btn btn-ghost btn-start', adding && 'is-selected')} onClick={() => setAdding(true)}><Icon name="plus" size="sm" /><span className="trunc">{t('provider.add')}</span></button>
        <div className="caps">{t('roles.title')}</div>
        <button type="button" className={cx('prow', roles && 'on')} aria-current={roles || undefined} onClick={() => { setAdding(false); setSelected(ROLES); }}>
          <span className="mono-t k-rose"><Icon name="layers" size="sm" /></span>
          <span className="grow"><span className="med trunc">{t('roles.title')}</span><small className="trunc">{t('roles.short')}</small></span>
        </button>
      </div>
      {roles ? <Roles /> : (
      <div className="stackg">
        <div className="scr-h island nest">
          <div className="grow trunc-box"><h4 className="trunc">{provider?.name ?? t('provider.new')}</h4><p className="trunc">{provider ? t('provider.headNote', { kind: kindName(provider.kind), url: provider.base_url }) : t('provider.newNote')}</p></div>
          {provider && (provider.has_api_key ? <span className="badge ok"><span className="dot" />{t('provider.keyStored')}</span> : <span className="badge">{t('provider.noKey')}</span>)}
        </div>
        <div className="scr-b island nest inset scroll">
          <Form
            key={provider?.id ?? 'new'}
            provider={provider}
            onSaved={(p) => {
              setAdding(false);
              setSelected(p.id);
              void loadProviders();
            }}
          />
          {provider && (
            <>
              <div className="subh"><span className="semi">{t('spend.usage')}</span><span className="xs t3 trunc">{t('spend.usageNote')}</span></div>
              <ProviderSpend source={provider.id} />
            </>
          )}
          {provider && <ToolModeRow provider={provider} />}
          {provider && <Models provider={provider} />}
        </div>
      </div>
      )}
    </div>
  );
}
