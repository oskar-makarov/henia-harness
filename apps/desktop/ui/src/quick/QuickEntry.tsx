// The Quick Entry window: a prompt, where it goes and on which model. Enter sends it to
// the main window, which opens the session; Esc puts the window away. It has no
// connection to the core of its own: everything goes through the main window.
import { useEffect, useRef, useState } from 'react';
import { t } from '../i18n';
import { cx } from '../lib/format';
import { QUICK_HELLO, QUICK_SHOWN, QUICK_STATE, QUICK_SUBMIT, type QuickState, type QuickSubmit } from './protocol';

const inTauri = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

/** Sample state for the browser preview (?mock&quick). */
const DEMO: QuickState = {
  theme: globalThis.matchMedia?.('(prefers-color-scheme: light)').matches ? 'light' : 'dark',
  scale: 1,
  last: { id: 'demo-1', title: 'Add message queue to session runner' },
  project: 'C:\\dev\\henia',
  models: [
    { provider_id: 'venice', provider: 'Venice', model: 'qwen3-coder' },
    { provider_id: 'venice', provider: 'Venice', model: 'llama-3.3-70b' },
    { provider_id: 'openrouter', provider: 'OpenRouter', model: 'anthropic/claude-sonnet-4' },
  ],
  model: { provider_id: 'venice', model: 'qwen3-coder' },
};

async function emitToMain(event: string, payload?: unknown) {
  if (!inTauri) return;
  const { emitTo } = await import('@tauri-apps/api/event');
  await emitTo('main', event, payload);
}

/** The size of the quick window at 100 %, as the shell creates it. */
const SIZE = { width: 640, height: 196 };

/** Takes over the main window's scale: the same zoom, and a window grown to fit it. */
async function fit(scale: number) {
  if (!inTauri) return;
  const [{ getCurrentWebview }, { getCurrentWindow, LogicalSize }] = await Promise.all([import('@tauri-apps/api/webview'), import('@tauri-apps/api/window')]);
  const win = getCurrentWindow();
  await getCurrentWebview().setZoom(scale);
  await win.setSize(new LogicalSize(Math.round(SIZE.width * scale), Math.round(SIZE.height * scale)));
  await win.center();
}

async function hide() {
  if (!inTauri) return;
  const { invoke } = await import('@tauri-apps/api/core');
  await invoke('quick_hide');
}

export function QuickEntry() {
  const [state, setState] = useState<QuickState | null>(inTauri ? null : DEMO);
  const [text, setText] = useState('');
  const [target, setTarget] = useState<'new' | 'last'>('new');
  const [model, setModel] = useState('');
  const area = useRef<HTMLTextAreaElement>(null);

  useEffect(() => {
    if (!inTauri) return;
    let off: (() => void)[] = [];
    void (async () => {
      const { listen } = await import('@tauri-apps/api/event');
      off = [
        await listen<QuickState>(QUICK_STATE, (e) => {
          setState(e.payload);
          // A new project-less start can only continue.
          if (!e.payload.project) setTarget('last');
        }),
        await listen(QUICK_SHOWN, () => {
          void emitToMain(QUICK_HELLO);
          area.current?.focus();
          area.current?.select();
        }),
      ];
      void emitToMain(QUICK_HELLO);
    })();
    return () => off.forEach((f) => f());
  }, []);

  useEffect(() => {
    if (state) document.documentElement.dataset.theme = state.theme;
  }, [state]);
  const scale = state?.scale ?? 1;
  useEffect(() => {
    void fit(scale).catch(() => undefined);
  }, [scale]);

  const chosen = state?.models.find((m) => `${m.provider_id}/${m.model}` === model) ?? null;
  const canNew = !!state?.project;
  const canLast = !!state?.last;
  const send = () => {
    const value = text.trim();
    if (!value || (target === 'new' ? !canNew : !canLast)) return;
    const payload: QuickSubmit = { text: value, target, model: target === 'new' && chosen ? { provider_id: chosen.provider_id, model: chosen.model } : null };
    void emitToMain(QUICK_SUBMIT, payload).then(hide);
    setText('');
  };

  return (
    <div
      className="quick nest"
      onKeyDown={(e) => {
        if (e.key === 'Escape') {
          e.preventDefault();
          void hide();
        }
      }}
    >
      <div className="quick-h" data-tauri-drag-region>
        <svg className="mk" aria-hidden="true"><use href="#mark" /></svg>
        <b data-tauri-drag-region>{t('quick.title')}</b>
        <span className="grow" data-tauri-drag-region />
        <span className="xs t3"><kbd>{t('key.enter')}</kbd> {t('quick.send')} · <kbd>{t('key.esc')}</kbd> {t('common.close')}</span>
      </div>
      <textarea
        ref={area}
        className="quick-in scroll"
        autoFocus
        rows={2}
        value={text}
        aria-label={t('quick.prompt')}
        placeholder={t('quick.placeholder')}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === 'Enter' && !e.shiftKey && !e.nativeEvent.isComposing) {
            e.preventDefault();
            send();
          }
        }}
      />
      <div className="quick-f">
        <div className="seg" role="radiogroup" aria-label={t('quick.where')}>
          <button type="button" role="radio" aria-checked={target === 'new'} className={cx(target === 'new' && 'on')} disabled={!canNew} onClick={() => setTarget('new')}>{t('quick.new')}</button>
          <button type="button" role="radio" aria-checked={target === 'last'} className={cx(target === 'last' && 'on')} disabled={!canLast} onClick={() => setTarget('last')}>
            <span className="trunc">{state?.last ? t('quick.continue', { title: state.last.title }) : t('quick.noLast')}</span>
          </button>
        </div>
        <span className="grow" />
        {target === 'new' && state && state.models.length > 0 && (
          <label className="quick-model">
            <span className="sr-only">{t('quick.model')}</span>
            <select value={model} onChange={(e) => setModel(e.target.value)}>
              <option value="">{state.model ? t('quick.defaultModel', { model: state.model.model }) : t('quick.defaultModelNone')}</option>
              {state.models.map((m) => (
                <option key={`${m.provider_id}/${m.model}`} value={`${m.provider_id}/${m.model}`}>{`${m.model} · ${m.provider}`}</option>
              ))}
            </select>
          </label>
        )}
        <button type="button" className="btn btn-primary btn-sm" disabled={!text.trim() || (target === 'new' ? !canNew : !canLast)} onClick={send}>
          {t('quick.send')}
        </button>
      </div>
    </div>
  );
}
