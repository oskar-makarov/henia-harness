// A question of `ask_owner` waiting for the owner: its options and a field for their own words.
import { useRef, useState } from 'react';
import type { OwnerQuestion } from '@protocol/OwnerQuestion';
import { useApp } from '../state/store';
import { remoteClient } from '../transport';
import { t } from '../i18n';
import { Icon } from './ui';
import { useSettled } from '../lib/settled';

/** `owner`: the session that asks, when it is not the one on screen. */
export function Question({ question, owner, layout, onAnswered }: { question: OwnerQuestion; owner?: string; layout?: string; onAnswered?: () => void }) {
  const answerQuestion = useApp((s) => s.answerQuestion);
  const [text, setText] = useState(question.draft ?? '');
  const [busy, setAnswering] = useState(false);
  const answering = !useSettled(layout) || busy;
  const inFlight = useRef(false);
  const answer = async (value: string | null) => {
    if (inFlight.current) return;
    inFlight.current = true;
    setAnswering(true);
    try {
      await answerQuestion(question.id, value, owner);
      onAnswered?.();
    } catch {
      // The store shows the error; the card stays for another try.
    } finally {
      inFlight.current = false;
      setAnswering(false);
    }
  };
  const send = () => {
    if (text.trim()) void answer(text.trim());
  };
  return (
    <div className="perm nest ask" role="group" aria-label={t('ask.title')} aria-busy={answering}>
      <div className="perm-h">
        <Icon name="chat" />
        <b>{t('ask.title')}</b>
        <span className="t3 xs trunc">{t(question.wait ? 'ask.waiting' : 'ask.later')}</span>
      </div>
      <div className="perm-b">
        <p className="ask-q" dir="auto">{question.question}</p>
        {question.options.length > 0 && (
          <div className="ask-options">
            {question.options.map((option, index) => (
              <button key={index} type="button" className="btn btn-secondary btn-sm" dir="auto" disabled={answering} onClick={() => void answer(option)}>{option}</button>
            ))}
          </div>
        )}
        <textarea
          className="input"
          rows={2}
          dir="auto"
          aria-label={t('ask.own')}
          placeholder={t('ask.own')}
          value={text}
          disabled={busy}
          onChange={(e) => setText(e.target.value)}
          onKeyDown={(e) => {
            // On a phone Enter is a new line: the button sends.
            if (e.key !== 'Enter' || e.shiftKey || e.nativeEvent.isComposing || remoteClient) return;
            e.preventDefault();
            send();
          }}
        />
      </div>
      <div className="perm-f">
        <button type="button" className="btn btn-primary btn-sm" disabled={answering || !text.trim()} onClick={send}>{t('ask.send')}</button>
        <span className="grow" />
        <button type="button" className="btn btn-ghost btn-sm" disabled={answering} onClick={() => void answer(null)}>{t('ask.skip')}</button>
      </div>
    </div>
  );
}
