// One user terminal on xterm.js. Each tab keeps its terminal and shell while the panel
// shows other things; closing the tab ends the shell. Loaded only when a terminal opens.
import { useEffect, useRef, useState } from 'react';
import { Terminal } from '@xterm/xterm';
import { FitAddon } from '@xterm/addon-fit';
import { SearchAddon } from '@xterm/addon-search';
import '@xterm/xterm/css/xterm.css';
import { useApp } from '../state/store';
import { t } from '../i18n';
import { openPty, useTerminals, type Pty } from '../lib/terminals';
import { Icon, IconButton } from './ui';

interface Live {
  term: Terminal;
  fit: FitAddon;
  search: SearchAddon;
  host: HTMLDivElement;
  pty: Promise<Pty | null>;
}

const live = new Map<string, Live>();

/** The colours of the theme, read from the design tokens. */
function theme() {
  const css = getComputedStyle(document.documentElement);
  const v = (name: string, fallback: string) => css.getPropertyValue(name).trim() || fallback;
  const dark = document.documentElement.dataset.theme !== 'light';
  return {
    background: v('--color-bg-sunken', dark ? '#121410' : '#EFEBE4'),
    foreground: v('--color-text-primary', dark ? '#E8E6E1' : '#22261F'),
    cursor: v('--color-accent', '#C8893E'),
    selectionBackground: dark ? '#3A4A3A' : '#D8E2C8',
    black: dark ? '#22261F' : '#22261F',
    red: dark ? '#F2877F' : '#B3261E',
    green: dark ? '#9BC88B' : '#3B7A2A',
    yellow: dark ? '#E0C26B' : '#8A6A00',
    blue: dark ? '#8FB4E0' : '#2B5C9E',
    magenta: dark ? '#C9A2E0' : '#7A3E9E',
    cyan: dark ? '#86C8C0' : '#1F6F68',
    white: dark ? '#E8E6E1' : '#4A4E46',
  };
}

function start(key: string, cwd: string): Live {
  const term = new Terminal({
    fontFamily: getComputedStyle(document.documentElement).getPropertyValue('--font-mono').trim() || 'Consolas, monospace',
    fontSize: 13,
    cursorBlink: true,
    scrollback: 5000,
    allowProposedApi: true,
    theme: theme(),
  });
  const fit = new FitAddon();
  const search = new SearchAddon();
  term.loadAddon(fit);
  term.loadAddon(search);
  const host = document.createElement('div');
  host.className = 'uterm-host';
  term.open(host);
  term.element?.querySelector('.xterm-viewport')?.setAttribute('role', 'presentation');
  // Copy and paste as in other terminals: Ctrl+C copies when text is selected, else interrupts.
  term.attachCustomKeyEventHandler((e) => {
    if (e.type !== 'keydown') return true;
    const mod = e.ctrlKey || e.metaKey;
    if (mod && (e.key === 'c' || e.key === 'C') && (e.shiftKey || term.hasSelection())) {
      void navigator.clipboard.writeText(term.getSelection());
      return false;
    }
    // Ctrl+V: not a key for the shell; the browser's own paste follows and xterm takes it,
    // with no clipboard permission to ask for.
    if (mod && (e.key === 'v' || e.key === 'V')) return false;
    return true;
  });
  const pty = openPty(cwd, term.cols, term.rows, (bytes) => {
    if (!bytes.length) term.write(`\r\n\x1b[2m${t('term.ended')}\x1b[0m\r\n`);
    else term.write(bytes);
  }).catch((error) => {
    term.write(`\x1b[31m${String(error)}\x1b[0m\r\n`);
    return null;
  });
  term.onData((data) => void pty.then((p) => p?.write(data)));
  term.onResize(({ cols, rows }) => void pty.then((p) => p?.resize(cols, rows)));
  const l = { term, fit, search, host, pty };
  live.set(key, l);
  return l;
}

/** Ends a tab's shell and drops its terminal. */
export function endTerminal(key: string) {
  const l = live.get(key);
  if (!l) return;
  live.delete(key);
  void l.pty.then((p) => p?.close());
  l.term.dispose();
}

export function UserTerminal({ tabKey, cwd }: { tabKey: string; cwd: string }) {
  const box = useRef<HTMLDivElement>(null);
  const themeName = useApp((s) => s.theme);
  const [finding, setFinding] = useState(false);
  const [query, setQuery] = useState('');

  useEffect(() => {
    const l = live.get(tabKey) ?? start(tabKey, cwd);
    box.current!.appendChild(l.host);
    const refit = () => {
      try {
        l.fit.fit();
      } catch {
        // Not laid out yet.
      }
    };
    const ro = new ResizeObserver(refit);
    ro.observe(box.current!);
    refit();
    l.term.focus();
    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.shiftKey && (e.key === 'f' || e.key === 'F')) {
        e.preventDefault();
        setFinding(true);
      }
    };
    l.host.addEventListener('keydown', onKey, true);
    return () => {
      ro.disconnect();
      l.host.removeEventListener('keydown', onKey, true);
      l.host.remove();
    };
  }, [tabKey, cwd]);

  useEffect(() => {
    const l = live.get(tabKey);
    if (l) l.term.options.theme = theme();
  }, [themeName, tabKey]);

  const find = (back = false) => {
    const s = live.get(tabKey)?.search;
    if (!s || !query) return;
    if (back) s.findPrevious(query);
    else s.findNext(query);
  };

  return (
    <div className="uterm">
      {finding && (
        <div className="uterm-find">
          <Icon name="search" size="sm" />
          <input
            className="input"
            autoFocus
            value={query}
            aria-label={t('term.find')}
            placeholder={t('term.find')}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === 'Enter') find(e.shiftKey);
              if (e.key === 'Escape') {
                setFinding(false);
                live.get(tabKey)?.term.focus();
              }
            }}
          />
          <IconButton small label={t('term.findPrev')} icon="up" onClick={() => find(true)} />
          <IconButton small label={t('term.findNext')} icon="down" onClick={() => find()} />
          <IconButton small label={t('common.close')} icon="x" onClick={() => setFinding(false)} />
        </div>
      )}
      {!finding && <button type="button" className="uterm-find-btn btn btn-ghost btn-sm btn-icon" aria-label={t('term.findKey')} data-tip={t('term.findKey')} onClick={() => setFinding(true)}><Icon name="search" size="sm" /></button>}
      <div className="uterm-box" ref={box} />
    </div>
  );
}

/** Closing a tab also ends its shell. */
export function closeTerminalTab(key: string) {
  endTerminal(key);
  useTerminals.getState().close(key);
}
