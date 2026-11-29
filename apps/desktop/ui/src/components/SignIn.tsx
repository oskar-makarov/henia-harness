// The sign-in dialog for a CLI agent: the page to open, a code to type there or one to
// paste back, and the result. The agent's own CLI does the signing in; Henia only shows
// what it asks for.
import { useEffect, useState } from 'react';
import { listenSignIns, openPage, openTerminalSignIn, startSignIn, useSignIn } from '../lib/signin';
import { transport } from '../transport';
import { t } from '../i18n';
import { shell } from '../lib/shell';
import { CopyButton, Icon, Modal } from './ui';
import '../styles/signin.css';

export function SignInDialog() {
  const open = useSignIn((s) => s.open);
  const run = useSignIn((s) => (s.open ? s.runs[s.open.id] : undefined));
  const close = useSignIn((s) => s.close);
  const [code, setCode] = useState('');
  const [sending, setSending] = useState(false);
  const [terminalFailed, setTerminalFailed] = useState(false);
  const [details, setDetails] = useState(false);
  useEffect(listenSignIns, []);
  useEffect(() => {
    setCode('');
    setTerminalFailed(false);
    setDetails(false);
  }, [open?.id]);
  if (!open) return null;

  const name = open.name;
  // An agent that cannot sign in here often names the page that explains why.
  const link = run?.state === 'failed' ? run.message?.match(/https:\/\/[^\s"'<>]+/)?.[0]?.replace(/[.,)]+$/, '') : undefined;
  const state = run?.state ?? 'running';
  const running = state === 'running';
  const cancel = () => {
    if (running) void transport.request({ type: 'CancelAgentSignIn', agent_id: open.id }).catch(() => undefined);
    close();
  };
  const send = async () => {
    setSending(true);
    try {
      await transport.request({ type: 'SendAgentSignInCode', agent_id: open.id, code });
      setCode('');
    } catch (error) {
      useSignIn.setState((s) => ({ runs: { ...s.runs, [open.id]: { ...s.runs[open.id], message: error instanceof Error ? error.message : String(error) } } }));
    }
    setSending(false);
  };
  const terminal = () => openTerminalSignIn(open.id).then(close, () => setTerminalFailed(true));

  const footer = running ? (
    <button type="button" className="btn btn-ghost" onClick={cancel}>{t('common.cancel')}</button>
  ) : state === 'done' ? (
    <button type="button" className="btn btn-primary" onClick={close}>{t('signin.finish')}</button>
  ) : (
    <>
      {shell && <button type="button" className="btn btn-ghost" onClick={() => void terminal()}><Icon name="term" size="sm" />{t('setup.openSignIn')}</button>}
      <button type="button" className="btn btn-primary" onClick={() => void startSignIn(open)}><Icon name="refresh" size="sm" />{t('signin.again')}</button>
    </>
  );

  return (
    <Modal title={t('signin.title', { name })} onClose={cancel} footer={footer}>
      <div className="signin">
        {state === 'done' ? (
          <div className="signin-end ok">
            <span className="signin-mark"><Icon name="check" /></span>
            <b>{t('signin.done', { name })}</b>
            <p>{t('signin.doneNote')}</p>
          </div>
        ) : state === 'failed' || state === 'cancelled' ? (
          <div className="signin-end bad">
            <span className="signin-mark"><Icon name="alert" /></span>
            <b>{t(state === 'failed' ? 'signin.failed' : 'signin.cancelled', { name })}</b>
            {run?.message && <p className="mono xs signin-why">{run.message}</p>}
            {link && <button type="button" className="btn btn-secondary btn-sm" onClick={() => openPage(link)}><Icon name="ext" size="sm" />{t('signin.openPageButton')}</button>}
            {terminalFailed && <p className="xs del">{t('signin.noTerminal')}</p>}
          </div>
        ) : (
          <>
            <p className="xs t2">{t('signin.note', { name })}</p>
            {!run?.url && !run?.code && (
              <p className="row gap-1 t2 signin-wait"><span className="spin" />{t('signin.starting', { name })}</p>
            )}
            {run?.url && (
              <div className="signin-step">
                <span className="signin-n">1</span>
                <div className="grow">
                  <b>{t('signin.openPage')}</b>
                  <p className="xs t3">{t('signin.openPageNote')}</p>
                  <div className="row gap-1 signin-acts">
                    <button type="button" className="btn btn-primary btn-sm" onClick={() => openPage(run.url!)}><Icon name="ext" size="sm" />{t('signin.openPageButton')}</button>
                    <CopyButton text={run.url} label={t('signin.copyLink')} />
                  </div>
                </div>
              </div>
            )}
            {run?.code && (
              <div className="signin-step">
                <span className="signin-n">2</span>
                <div className="grow">
                  <b>{t('signin.typeCode')}</b>
                  <div className="row gap-1 signin-acts">
                    <code className="signin-code">{run.code}</code>
                    <CopyButton text={run.code} label={t('signin.copyCode')} />
                  </div>
                </div>
              </div>
            )}
            {run?.asks_for_code && (
              <div className="signin-step">
                <span className="signin-n">2</span>
                <form className="grow" onSubmit={(e) => { e.preventDefault(); if (code.trim()) void send(); }}>
                  <b>{t('signin.pasteCode')}</b>
                  <p className="xs t3">{t('signin.pasteCodeNote')}</p>
                  <div className="row gap-1 signin-acts">
                    <input className="input mono grow" value={code} autoComplete="off" spellCheck={false} placeholder={t('signin.codeHint')} aria-label={t('signin.pasteCode')} onChange={(e) => setCode(e.target.value)} />
                    <button type="submit" className="btn btn-primary" disabled={sending || !code.trim()}>{sending && <span className="spin" />}{t('signin.send')}</button>
                  </div>
                </form>
              </div>
            )}
            {run?.url && <p className="row gap-1 xs t3 signin-wait"><span className="spin" />{t('signin.waiting')}</p>}
            {run?.message && <p className="xs del">{run.message}</p>}
          </>
        )}
        {!!run?.output.length && state !== 'done' && (
          <div className="signin-out">
            <button type="button" className="live xs t3" aria-expanded={details} onClick={() => setDetails(!details)}>
              <Icon name={details ? 'down' : 'right'} size="xs" />{t('signin.output', { name })}
            </button>
            {details && <pre className="mono">{run.output.join('\n')}</pre>}
          </div>
        )}
      </div>
    </Modal>
  );
}
