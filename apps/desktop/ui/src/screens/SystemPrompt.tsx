import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { RawRequest, SystemPromptView } from '../protocol/types';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t } from '../i18n';
import { CopyButton, Icon, Modal } from '../components/ui';
import { cx } from '../lib/format';
import { useMemory } from '../lib/memory';
import type { View } from '../state/store';
import type { Key } from '../i18n';

/** The request as it went over the wire: method, address, headers, body. */
const rawText = (r: RawRequest) => [`POST ${r.url}`, ...r.headers.map(([k, v]) => `${k}: ${v}`), '', r.body].join('\n');

const COLORS = ['c-acc', 'c-inf', 'c-ok', 'c-mut'];
const lineCount = (text: string) => text.split('\n').length;
const numbers = (from: number, count: number) => Array.from({ length: count }, (_, i) => from + i).join('\n');
/** The same rough estimate the core uses: characters divided by four. */
const estimate = (text: string) => Math.ceil(text.length / 4);

function BaseEditor({ value, onChange, label = t('prompt.base') }: { value: string; onChange: (v: string) => void; label?: string }) {
  const ref = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => {
    const el = ref.current!;
    el.style.height = 'auto';
    el.style.height = `${el.scrollHeight}px`;
  }, [value]);
  return <textarea ref={ref} className="tx" aria-label={label} spellCheck={false} wrap="off" value={value} onChange={(e) => onChange(e.target.value)} />;
}

const useEngine = () => useApp((s) => s.summaries.find((x) => x.id === s.activeId)?.engine);

type Adds = { icon: string; cat: string; title: string; note: string; to?: View; needsProject?: boolean };

/** What Henia adds to a session whose agent builds its own prompt, with links to those pages. */
function AgentPrompt({ agent, engine }: { agent: string; engine: NonNullable<ReturnType<typeof useEngine>> }) {
  const setView = useApp((s) => s.setView);
  const project = useApp((s) => s.projectPath);
  const memory = useMemory((s) => s.status);
  useEffect(() => {
    void useMemory.getState().load();
  }, []);
  const memoryNote: string =
    memory?.state === 'connected' ? t(`prompt.memoryAgent.${engine.memory ?? 'not_supported'}` as Key, { agent }) : t('prompt.adds.memoryOff', { agent });
  const rows: Adds[] = [
    { icon: 'list', cat: 'k-acc', title: t('project.card'), note: t('prompt.adds.cardText', { agent }), to: 'card', needsProject: true },
    { icon: 'pencil', cat: 'k-plum', title: t('project.styles'), note: t('prompt.adds.stylesText', { agent }), to: 'styles' },
    { icon: 'file', cat: 'k-sea', title: t('project.rules'), note: t('prompt.adds.rulesText', { agent }), to: 'rules', needsProject: true },
    { icon: 'folder', cat: 'k-sky', title: t('project.knowledge'), note: t('prompt.adds.knowledgeText', { agent }), to: 'knowledge', needsProject: true },
    { icon: 'memory', cat: 'k-rose', title: t('setup.memory'), note: memoryNote, to: 'memory' },
    ...(engine.henia_tools ? [{ icon: 'plug', cat: 'k-clay', title: t('prompt.heniaTools'), note: t('prompt.heniaToolsText', { agent }) }] : []),
  ];
  return (
    <div className="stackg set-page">
      <div className="scr-h island nest">
        <div className="grow trunc-box"><h4 className="trunc">{t('settings.prompt')}</h4><p className="trunc">{t('prompt.appliesTo', { project })}</p></div>
        <span className="badge wait"><Icon name="lock" />{t('prompt.byAgentBadge', { agent })}</span>
      </div>
      <div className="scr-b island nest inset scroll">
        <div className="set-in">
          <div className="set-empty agent-prompt">
            <div className="empty">
              <span className="ic"><Icon name="lock" /></span>
              <b>{t('prompt.agentOwnsTitle', { agent })}</b>
              <p>{t('prompt.agentBuilds', { agent })}</p>
            </div>
            <div>
              <div className="caps glist-h">{t('prompt.adds')}</div>
              <div className="glist nest">
                {rows.map((r) => (
                  <div key={r.title} className="gi">
                    <span className={cx('tool-ic', r.cat)}><Icon name={r.icon} /></span>
                    <span className="gi-t"><span className="med">{r.title}</span><small>{r.note}</small></span>
                    {r.to && (
                      <button type="button" className="btn btn-ghost btn-sm" disabled={r.needsProject && !project} onClick={() => setView(r.to!)}>
                        {t('prompt.adds.open')}<Icon name="right" size="sm" />
                      </button>
                    )}
                  </div>
                ))}
              </div>
              <p className="xs t3 glist-note">{t('prompt.adds.ownEngine')}</p>
            </div>
          </div>
        </div>
      </div>
    </div>
  );
}

export function SystemPrompt() {
  const engine = useEngine();
  // Not known yet: nothing is asked, so no error for an agent session flashes up.
  if (!engine) return null;
  if (engine.prompt === 'managed_by_agent') return <AgentPrompt agent={engine.agent_name ?? ''} engine={engine} />;
  return <HeniaPrompt />;
}

function HeniaPrompt() {
  const sessionId = useApp((s) => s.activeId);
  const project = useApp((s) => s.projectPath);
  const fail = useApp((s) => s.fail);
  const [prompt, setPrompt] = useState<SystemPromptView | null>(null);
  const [draft, setDraft] = useState('');
  const [raw, setRaw] = useState<RawRequest | null | undefined>(undefined);
  const memory = useMemory((s) => s.status);
  const [memDraft, setMemDraft] = useState<string | null>(null);
  useEffect(() => {
    void useMemory.getState().load();
  }, []);

  const show = useCallback((p: SystemPromptView) => {
    setPrompt(p);
    setDraft(p.blocks.find((b) => b.id === 'base')?.text ?? '');
  }, []);
  const load = useCallback(
    () => (sessionId ? transport.request({ type: 'GetSystemPrompt', session_id: sessionId }).then((r) => show(r.prompt)) : Promise.resolve()),
    [sessionId, show],
  );

  useEffect(() => {
    if (!sessionId) return;
    let live = true;
    transport
      .request({ type: 'GetSystemPrompt', session_id: sessionId })
      .then((r) => live && show(r.prompt))
      .catch(fail);
    return () => {
      live = false;
    };
  }, [sessionId, show, fail]);
  if (!prompt) return null;

  const saved = prompt.blocks.find((b) => b.id === 'base')?.text ?? '';
  const texts = prompt.blocks.map((b) => (b.id === 'base' ? draft : b.text));
  const tokens = texts.map(estimate);
  const total = tokens.reduce((a, b) => a + b, 0);
  // Numbering runs through the whole system message.
  const starts = texts.map((_, i) => texts.slice(0, i).reduce((n, block) => n + lineCount(block) + 1, 1));
  const setBase = (text: string | null) => {
    return transport.request({ type: 'SetBasePrompt', text }).then(load).catch(fail);
  };
  const memoryOn = memory?.state === 'connected';
  const setMemory = async (run: () => Promise<void>) => {
    await run();
    setMemDraft(null);
    await load().catch(fail);
  };
  // The memory block while it is off: shown in its place, not part of the message.
  const offBlock = memoryOn && !memory!.in_prompt && !prompt.blocks.some((b) => b.id === 'memory') ? { id: 'memory', title: t('setup.memory'), source: null, text: memory!.prompt } : null;
  const shown = offBlock ? [prompt.blocks[0], offBlock, ...prompt.blocks.slice(1)] : prompt.blocks;
  const matches = prompt.last_sent_sha256 === null ? null : prompt.last_sent_sha256 === prompt.sha256;

  return (
    <div className="prompt-screen">
      <div className="scr-h island nest">
        <div className="grow trunc-box"><h4 className="trunc">{t('settings.prompt')}</h4><p className="trunc">{t('prompt.appliesTo', { project })}</p></div>
        <span className="badge ok"><Icon name="eye" />{t('prompt.nothingHidden')}</span>
        <button type="button" className="btn btn-ghost" onClick={() => void setBase(null)}><Icon name="undo" />{t('prompt.reset')}</button>
        <button type="button" className="btn btn-primary" disabled={draft === saved} onClick={() => void setBase(draft)}>{t('prompt.save')}</button>
      </div>
      <div className="pe">
        <div className="pe-ed island nest scroll">
          {shown.map((b, n) => {
            const off = b === offBlock;
            const i = prompt.blocks.indexOf(b);
            if (b.id === 'memory' && memoryOn) {
              const edited = memory!.prompt !== memory!.default_prompt;
              return (
                <div className={cx('pe-blk pe-mem', off && 'off')} key={b.id}>
                  <div className="pe-bh">
                    <span className="med">{n + 1} · {b.title}</span>
                    <span className="t3">{t('prompt.fromMemory')}</span>
                    {edited && <span className="badge sq">{t('prompt.edited')}</span>}
                    <span className="end">
                      {!off && <span className="num">{t('prompt.tokens', { count: tokens[i] })}</span>}
                      {memDraft === null && <button type="button" className="btn btn-ghost btn-sm" onClick={() => setMemDraft(memory!.prompt)}><Icon name="pencil" size="sm" />{t('prompt.edit')}</button>}
                      {edited && memDraft === null && <button type="button" className="btn btn-ghost btn-sm" onClick={() => void setMemory(() => useMemory.getState().setPrompt(null))}><Icon name="undo" size="sm" />{t('prompt.resetBlock')}</button>}
                      <button type="button" role="switch" aria-checked={!off} aria-label={t('prompt.inPrompt')} data-tip={t('prompt.inPrompt')} className={cx('sw-t', !off && 'on')} onClick={() => void setMemory(() => useMemory.getState().setInPrompt(off))} />
                    </span>
                  </div>
                  {off && <p className="pe-off xs t3">{t('prompt.offNote')}</p>}
                  <div className="pe-tx">
                    <div className="ln">{off ? '' : numbers(starts[i], lineCount(texts[i]))}</div>
                    {memDraft !== null ? <BaseEditor value={memDraft} onChange={setMemDraft} label={b.title} /> : <div className="tx scroll">{b.text}</div>}
                  </div>
                  {memDraft !== null && (
                    <div className="pe-acts">
                      <button type="button" className="btn btn-ghost btn-sm" onClick={() => setMemDraft(null)}>{t('prompt.cancel')}</button>
                      <button type="button" className="btn btn-primary btn-sm" disabled={memDraft === memory!.prompt} onClick={() => { void setMemory(() => useMemory.getState().setPrompt(memDraft)); }}>{t('prompt.saveBlock')}</button>
                    </div>
                  )}
                </div>
              );
            }
            return (
              <div className="pe-blk" key={b.id}>
                <div className="pe-bh">
                  <span className="med">{n + 1} · {b.title}</span>
                  {b.source && <span className="mono t3">{b.source}</span>}
                  {b.id === 'base' && draft !== saved && <span className="badge sq warn">{t('prompt.notSaved')}</span>}
                  <span className="end"><span className="num">{t('prompt.tokens', { count: tokens[i] })}</span><span>{b.id === 'base' ? t('prompt.editable') : b.source ? t('prompt.fromFile') : t('prompt.byHenia')}</span></span>
                </div>
                <div className="pe-tx">
                  <div className="ln">{numbers(starts[i], lineCount(texts[i]))}</div>
                  {b.id === 'base' ? <BaseEditor value={draft} onChange={setDraft} /> : <div className="tx scroll">{b.text}</div>}
                </div>
              </div>
            );
          })}
          <div className="pe-bh foot">
            <Icon name="node" size="sm" className="t3" />
            <span className="t2">{t('prompt.toolsNote')}</span>
          </div>
        </div>
        <div className="pe-side island nest scroll">
          <div className="alert nest acc">
            <Icon name="eye" />
            <div className="grow"><b>{t('prompt.whole')}</b><p className="xs">{t('prompt.wholeText')}</p></div>
          </div>
          <div>
            <div className="row mb-2"><span className="semi">{t('prompt.message')}</span><span className="grow" /><span className="num t2">{t('prompt.tokens', { count: total })}</span></div>
            <div className="meter" aria-hidden="true">
              {prompt.blocks.map((b, i) => <i key={b.id} className={COLORS[i % COLORS.length]} style={{ width: `${(tokens[i] / Math.max(1, total)) * 100}%` }} />)}
            </div>
            <div className="lg">
              {prompt.blocks.map((b, i) => [<i key={`${b.id}c`} className={COLORS[i % COLORS.length]} />, <span key={`${b.id}t`}>{b.title}</span>, <span key={`${b.id}n`} className="num t3">{tokens[i]}</span>])}
            </div>
          </div>
          <div className="stack mt-auto">
            <div className="xs t3">{t('prompt.checksum')}</div>
            <div className="chip mono block">{t('prompt.sha', { hash: prompt.sha256 })}</div>
            {matches !== null && (
              <span className={matches ? 'hint ok row' : 'hint row'}>
                <Icon name={matches ? 'check' : 'info'} size="sm" />
                {matches ? t('prompt.sameAsLast') : t('prompt.earlier')}
              </span>
            )}
            <button
              type="button"
              className="btn btn-secondary"
              disabled={!sessionId}
              onClick={() => {
                transport.request({ type: 'GetLastRequest', session_id: sessionId! }).then((r) => setRaw(r.request)).catch(fail);
              }}
            >
              <Icon name="ext" />{t('prompt.viewRaw')}
            </button>
            <span className="xs t3">{t('prompt.viewRawNote')}</span>
          </div>
        </div>
      </div>
      {raw !== undefined && (
        <Modal
          title={t('prompt.lastRequest')}
          onClose={() => setRaw(undefined)}
          footer={<>{raw && <CopyButton text={raw.body} label={t('prompt.copyJson')} />}<button type="button" className="btn btn-secondary" onClick={() => setRaw(undefined)}>{t('common.close')}</button></>}
        >
          {raw ? (
            <pre className="raw scroll">{rawText(raw)}</pre>
          ) : (
            <p>{t('prompt.noRequest')}</p>
          )}
        </Modal>
      )}
    </div>
  );
}
