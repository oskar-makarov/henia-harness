import { useEffect, useRef, useState } from 'react';
import type { UsageSummary } from '@protocol/UsageSummary';
import type { UsageTotals } from '../protocol/types';
import type { SessionInfo } from '../protocol/types';
import { useApp } from '../state/store';
import { transport } from '../transport';
import { t } from '../i18n';
import { fmtCost, fmtTokens } from '../lib/format';
import { shell, type TrayItem, type TrayState } from '../lib/shell';
import { Modal } from './ui';
import { asks, attention } from '../lib/attention';
import { useUpdates, type UpdateView } from '../lib/updates';
import { updateLine } from './Updates';
import { feature } from '../lib/privacy';

const WORKING = new Set<SessionInfo['state']>(['running', 'waiting_for_limit']);
const NEEDS_YOU = new Set<SessionInfo['state']>(['waiting_for_user', 'needs_balance']);
/** Sessions that need you, listed one by one in the menu. */
const LISTED = 5;

const spend = (u: UsageTotals) => ({ tokens: fmtTokens(u.input_tokens + u.output_tokens), cost: fmtCost(u.cost_usd) });

/** The tray: its menu and icon follow the sessions; it opens sessions and quits the app. */
function updateItem(update: UpdateView | null): TrayItem {
  const s = update?.status;
  if (update?.ready) return { id: 'updates', label: t('tray.updateReady', { version: update.ready.version }), enabled: true };
  if (s?.state === 'checking' || s?.state === 'downloading') return { id: 'updates', label: updateLine(s) ?? '', enabled: false };
  return { id: 'updates', label: t('tray.updates'), enabled: !!update };
}

function trayState(all: SessionInfo[], usage: UsageSummary | null, update: UpdateView | null = null): TrayState {
  const summaries = all.filter((s) => s.kind !== 'subagent');
  const working = summaries.filter((s) => WORKING.has(s.state));
  // The same list as in the queue: a session once, whoever in it asks.
  const waiting = new Set(attention(all).filter(asks).map((i) => i.sessionId));
  const needs = summaries.filter((s) => waiting.has(s.id));
  const item = (id: string, label: string, enabled = true): TrayItem => ({ id, label, enabled });
  const sep = item('', '', false);
  const items: TrayItem[] = [item('open', t('tray.open')), sep];
  if (usage) {
    items.push(item('today', t('tray.today', spend(usage.today)), false), item('month', t('tray.month', spend(usage.month)), false));
  } else {
    items.push(item('usage', t('tray.noData'), false));
  }
  items.push(sep);
  items.push(working.length ? item(`session:${working[0].id}`, t('tray.working', { count: working.length })) : item('working', t('tray.noneWorking'), false));
  if (needs.length) {
    items.push(item(`session:${needs[0].id}`, t('tray.needs', { count: needs.length })));
    for (const s of needs.slice(0, LISTED)) items.push(item(`session:${s.id}`, t('tray.session', { title: s.title })));
  }
  items.push(sep, item('new', t('tray.new')), updateItem(update), item('support', t('tray.support')), sep, item('quit', t('tray.quit')));
  return {
    status: needs.length ? 'attention' : working.length ? 'busy' : 'idle',
    tooltip: working.length || needs.length ? t('tray.tooltipBusy', { working: working.length, needs: needs.length }) : t('app.name'),
    items,
    hint_title: t('tray.hintTitle'),
    hint_body: t('tray.hintBody'),
  };
}

/** The tray menu as the shell shows it, drawn in the window: for screenshots only. */
export function TrayPreview() {
  const summaries = useApp((s) => s.summaries);
  const [usage, setUsage] = useState<UsageSummary | null>(null);
  useEffect(() => {
    transport.request({ type: 'GetUsageSummary' }).then((r) => setUsage(r.summary), () => undefined);
  }, []);
  const state = trayState(summaries, usage, useUpdates.getState().view);
  return (
    <div className="menu nest tray-preview" role="menu" aria-label={state.tooltip}>
      {state.items.map((it, i) => (it.id === '' ? <hr key={i} /> : <button key={i} type="button" role="menuitem" className="mi" disabled={!it.enabled}><span className="trunc">{it.label}</span></button>))}
    </div>
  );
}

/** Stops the running sessions, so their commands end too, then quits. */
async function quitNow() {
  // Subagents stop with their parent.
  const running = useApp.getState().summaries.filter((s) => s.kind !== 'subagent' && (WORKING.has(s.state) || NEEDS_YOU.has(s.state)));
  const stops = Promise.allSettled(running.map((s) => transport.request({ type: 'Stop', session_id: s.id })));
  await Promise.race([stops, new Promise((r) => setTimeout(r, 3000))]);
  await shell?.quit();
}

/** Keeps the tray in step with the sessions and answers its menu. Draws only the quit question. */
export function Tray() {
  const summaries = useApp((s) => s.summaries);
  const update = useUpdates((s) => s.view);
  const [usage, setUsage] = useState<UsageSummary | null>(null);
  const [asking, setAsking] = useState(0);
  const sent = useRef('');

  // Spend for the menu: once, then from the core's own updates.
  useEffect(() => {
    if (!shell) return;
    transport.request({ type: 'GetUsageSummary' }).then((r) => setUsage(r.summary), () => setUsage(null));
    return transport.subscribe((_, e) => {
      if (e.type === 'UsageSummaryUpdated') setUsage(e.summary);
    });
  }, []);

  useEffect(() => {
    if (!shell) return;
    const state = trayState(summaries, usage, update);
    const key = JSON.stringify(state);
    if (key === sent.current) return;
    sent.current = key;
    void shell.tray(state).catch(() => undefined);
  }, [summaries, usage, update]);

  // Notifications: a session that starts to need you, and a finished turn.
  useEffect(() => {
    if (!shell) return;
    const asked = new Set<string>();
    return transport.subscribe((sessionId, e) => {
      const before = useApp.getState().summaries.find((s) => s.id === sessionId);
      // A subagent's turn is part of its parent's; its questions reach the parent's feed.
      if (before?.kind === 'subagent') return;
      const title = before?.title ?? '';
      if (e.type === 'RemoteDeviceConnected') void shell!.notify(t('notify.phone', { name: e.name }), t('remote.title'));
      // A task's run says so itself, with the task's name and result.
      const tasked = useApp.getState().schedules.some((x) => {
        const last = x.history[x.history.length - 1];
        return x.notify && last?.session_id === sessionId && (last.outcome === 'running' || last.outcome === 'needs_user');
      });
      if (e.type === 'TaskNotice') {
        const n = e.notice;
        void shell!.notify(t(n.outcome === 'needs_user' ? 'notify.taskNeedsYou' : n.outcome === 'error' ? 'notify.taskFailed' : 'notify.taskDone', { name: n.name }), n.text);
      }
      if (tasked) return;
      // A question the turn waits for changes the state, which says so below.
      // The same question is sent again when it changes: it notifies once.
      if (e.type === 'QuestionAsked' && !asked.has(e.question.id)) {
        asked.add(e.question.id);
        if (!e.question.wait) void shell!.notify(t('notify.needsYou'), title);
      }
      if (e.type === 'TurnFinished') void shell!.notify(t('notify.finished'), title);
      if (e.type === 'SessionUpdated' && NEEDS_YOU.has(e.session.state) && before?.state !== e.session.state) void shell!.notify(t('notify.needsYou'), e.session.title);
    });
  }, []);

  useEffect(() => {
    if (!shell) return;
    const done = shell.onTray((id) => {
      feature('tray_open');
      const app = useApp.getState();
      if (id === 'new') void app.newSession();
      else if (id === 'support') {
        void shell!.show();
        app.setView('support');
      }
      else if (id === 'updates') {
        // Ready: the window opens with the Restart and update dialog; otherwise a check starts.
        const u = useUpdates.getState();
        if (u.view?.ready) {
          void shell!.show();
          u.ask(true);
        } else u.check();
      }
      else if (id.startsWith('session:')) void app.open(id.slice('session:'.length));
      else if (id === 'quit') {
        const count = app.summaries.filter((s) => s.kind !== 'subagent' && (WORKING.has(s.state) || NEEDS_YOU.has(s.state))).length;
        if (!count) void quitNow();
        else {
          void shell!.show();
          setAsking(count);
        }
      }
    });
    return () => void done.then((stop) => stop());
  }, []);

  if (!asking) return null;
  return (
    <Modal
      title={t('tray.quitTitle')}
      onClose={() => setAsking(0)}
      footer={
        <>
          <button type="button" className="btn btn-secondary" onClick={() => setAsking(0)}>{t('tray.keep')}</button>
          <button type="button" className="btn btn-danger" onClick={() => void quitNow()}>{t('tray.quitConfirm')}</button>
        </>
      }
    >
      <p>{t('tray.quitText', { count: asking })}</p>
    </Modal>
  );
}
