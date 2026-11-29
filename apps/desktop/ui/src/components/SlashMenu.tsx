// Slash commands in the composer: typing `/` lists them, the arrows choose, Enter or Tab
// takes one. A command with a list (/model) then lists what follows its word.
import { useEffect, useId, useMemo, useState, type KeyboardEvent } from 'react';
import { commandBySlash, parseSlash, rank, slashCommands, subscribeCommands, type AppCommand } from '../lib/commands';
import { useApp } from '../state/store';
import { t } from '../i18n';
import { cx } from '../lib/format';
import { Icon } from './ui';
import { showChildren } from './Palette';

type Row = { command: AppCommand; hits: number[] };

/** The slash command list for the composer text, with its keys. */
export function useSlash(text: string, setText: (text: string) => void) {
  const sessionId = useApp((s) => s.activeId);
  const projectPath = useApp((s) => s.projectPath);
  const sessionReady = useApp((s) => !!(s.activeId && s.sessions[s.activeId]?.summary));
  const [commands, setCommands] = useState<AppCommand[]>([]);
  const [children, setChildren] = useState<{ of: string; list: AppCommand[] } | null>(null);
  const [picked, setPicked] = useState({ text: '', i: 0 });
  const index = picked.text === text ? picked.i : 0;
  const setIndex = (f: (i: number) => number) => setPicked({ text, i: f(index) });
  const [closedFor, setClosedFor] = useState<string | null>(null);
  if (closedFor !== null && closedFor !== text) setClosedFor(null);
  const listId = useId();
  const slash = parseSlash(text);
  const typingWord = !!slash && !/\s/.test(text);

  // Read again whenever the composer starts a slash, so new skills and features show up.
  const starting = text.startsWith('/');
  useEffect(() => {
    if (!starting) return;
    let live = true;
    let generation = 0;
    const load = () => {
      const current = ++generation;
      void slashCommands((l) => live && current === generation && setCommands(l));
    };
    load();
    const off = subscribeCommands(load);
    return () => {
      live = false;
      off();
    };
  }, [starting, sessionId, projectPath, sessionReady]);

  const command = slash && !typingWord ? commands.find((c) => c.slash === slash.name) : undefined;
  useEffect(() => {
    if (!command?.children || children?.of === command.id) return;
    let live = true;
    void Promise.resolve(command.children()).then((list) => live && setChildren({ of: command.id, list }));
    return () => {
      live = false;
    };
  }, [command, children?.of]);

  const rows: Row[] = useMemo(() => {
    if (!slash || closedFor === text) return [];
    if (typingWord) return rank(slash.name, commands).filter((r) => r.command.slash).slice(0, 50);
    if (command?.children && children?.of === command.id) return rank(slash.arg, children.list).slice(0, 50);
    return [];
  }, [slash, typingWord, commands, command, children, closedFor, text]);

  const open = rows.length > 0;

  const take = (row: Row, how: 'enter' | 'tab') => {
    const c = row.command;
    if (typingWord) {
      // A command that needs more after its word gets the word and a space first.
      if (how === 'tab' || c.slashArgs) {
        setText(`/${c.slash} `);
        return;
      }
      setText('');
      if (c.children) showChildren(c);
      else void Promise.resolve(c.run?.('')).catch(useApp.getState().fail);
      return;
    }
    setText('');
    void Promise.resolve(c.run?.('')).catch(useApp.getState().fail);
  };

  /** True when the key was the menu's. */
  const onKeyDown = (e: KeyboardEvent<HTMLTextAreaElement>): boolean => {
    if (e.nativeEvent.isComposing || e.nativeEvent.keyCode === 229) return false;
    if (!open) return false;
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      setIndex((i) => (i + (e.key === 'ArrowDown' ? 1 : rows.length - 1)) % rows.length);
      return true;
    }
    if ((e.key === 'Enter' && !e.shiftKey) || e.key === 'Tab') {
      e.preventDefault();
      take(rows[index] ?? rows[0], e.key === 'Tab' ? 'tab' : 'enter');
      return true;
    }
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      setClosedFor(text);
      return true;
    }
    return false;
  };

  /**
   * Runs `/word arg` when the word is a command, instead of sending it as a message.
   * False for anything else, which is then sent as it is.
   */
  const runTyped = (value: string): boolean => {
    const s = parseSlash(value);
    const c = s && (commands.find((x) => x.slash === s.name) ?? commandBySlash(s.name));
    if (!s || !c) return false;
    if (!s.arg && c.children) showChildren(c);
    else void Promise.resolve(c.run?.(s.arg)).catch(useApp.getState().fail);
    return true;
  };

  const optionId = (i: number) => `${listId}-o${i}`;
  const menu = open ? (
    <div className="slash menu nest scroll" id={listId} role="listbox" aria-label={command ? command.title() : t('slash.title')}>
      <div className="mh caps" role="presentation">{command ? command.title() : t('slash.title')}</div>
      {rows.map((r, i) => (
        <div
          key={r.command.id}
          id={optionId(i)}
          role="option"
          aria-selected={i === index}
          className={cx('mi', i === index && 'is-hover')}
          onPointerDown={(e) => e.preventDefault()}
          onPointerMove={() => setIndex(() => i)}
          onClick={() => take(r, 'enter')}
        >
          <Icon name={r.command.icon ?? 'right'} size="sm" />
          {typingWord ? (
            <>
              <span className="mono slash-w">/{r.command.slash}</span>
              {r.command.slashArgs && <span className="t3 mono xs">{r.command.slashArgs()}</span>}
              <span className="trunc t2">{r.command.title()}</span>
            </>
          ) : (
            <span className="trunc">{r.command.title()}</span>
          )}
          {r.command.hint && <span className="end trunc pal-hint">{r.command.hint()}</span>}
        </div>
      ))}
      <div className="slash-f xs t3" aria-hidden="true"><kbd>{t('key.enter')}</kbd>{t('palette.run')}<kbd>{t('key.tab')}</kbd>{t('slash.complete')}<kbd>{t('key.esc')}</kbd>{t('common.close')}</div>
    </div>
  ) : null;

  /** Props for the textarea, so a screen reader follows the list. */
  const aria = open
    ? { role: 'combobox' as const, 'aria-expanded': true, 'aria-controls': listId, 'aria-autocomplete': 'list' as const, 'aria-activedescendant': optionId(index) }
    : {};

  return { menu, onKeyDown, runTyped, aria };
}
