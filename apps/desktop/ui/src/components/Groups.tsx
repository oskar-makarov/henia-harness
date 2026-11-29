// Project groups in the sidebar: a folded or open section per group, its menu, the field
// for a new one, the menu of a session row and dragging rows between groups. Dragging uses
// pointer events: with Tauri's file drop on, WebView2 sends no HTML drag events.
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties, type PointerEvent as ReactPointerEvent, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import type { ProjectGroup } from '../protocol/types';
import { remoteClient } from '../transport';
import { useApp } from '../state/store';
import { useGroups } from '../state/groups';
import { t } from '../i18n';
import { cx } from '../lib/format';
import { register, type AppCommand } from '../lib/commands';
import { usePalette } from './Palette';
import { Icon, Menu, Modal } from './ui';
import { RemovalItems } from './Removal';

/** The groups to move a session to, and "no project", as menu items. */
export function MoveItems({ sessionId, close }: { sessionId: string; close: () => void }) {
  const groups = useGroups((s) => s.groups);
  const current = useApp((s) => s.summaries.find((x) => x.id === sessionId)?.group_id ?? null);
  const at = groups.some((g) => g.id === current) ? current : null;
  const item = (id: string | null, label: string, icon: string) => (
    <button
      key={id ?? 'none'}
      type="button"
      role="menuitemradio"
      aria-checked={at === id}
      className={cx('mi', at === id && 'is-sel')}
      onClick={() => {
        close();
        if (at !== id) useGroups.getState().moveSession(sessionId, id);
      }}
    >
      <Icon name={icon} size="sm" /><span className="trunc">{label}</span>
      {at === id && <span className="end"><Icon name="check" size="sm" /></span>}
    </button>
  );
  return (
    <>
      <div className="mh caps">{t('groups.moveTo')}</div>
      {groups.map((g) => item(g.id, g.name, 'folder'))}
      {item(null, t('groups.none'), 'minus')}
      <hr />
      <button type="button" role="menuitem" className="mi" onClick={() => { close(); useGroups.getState().startCreate(); }}>
        <Icon name="plus" size="sm" /><span className="trunc">{t('groups.new')}</span>
      </button>
    </>
  );
}

/** A menu opened at the pointer, for the right click on a session row. */
function PointMenu({ at, onClose, children }: { at: { x: number; y: number }; onClose: () => void; children: (close: () => void) => ReactNode }) {
  const menu = useRef<HTMLDivElement>(null);
  const [style, setStyle] = useState<CSSProperties>({ left: at.x, top: at.y, visibility: 'hidden' });
  useLayoutEffect(() => {
    const m = menu.current!.getBoundingClientRect();
    setStyle({ left: Math.max(0, Math.min(at.x, innerWidth - m.width)), top: Math.max(0, Math.min(at.y, innerHeight - m.height)) });
    menu.current!.querySelector<HTMLElement>('.mi')?.focus();
  }, [at]);
  useEffect(() => {
    const away = (e: PointerEvent) => !menu.current?.contains(e.target as Node) && onClose();
    document.addEventListener('pointerdown', away);
    return () => document.removeEventListener('pointerdown', away);
  }, [onClose]);
  return createPortal(
    <div
      className="menu nest pop-menu"
      role="menu"
      ref={menu}
      style={style}
      onKeyDown={(e) => {
        if (e.key === 'Escape') onClose();
        if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
          e.preventDefault();
          const items = [...menu.current!.querySelectorAll<HTMLElement>('.mi')];
          const i = items.indexOf(document.activeElement as HTMLElement);
          items[(i + (e.key === 'ArrowDown' ? 1 : items.length - 1)) % items.length]?.focus();
        }
      }}
    >
      {children(onClose)}
    </div>,
    document.body,
  );
}

/** The right-click menu of a session row: open it, or move it to a project. */
export function RowMenu({ sessionId, at, onClose }: { sessionId: string; at: { x: number; y: number }; onClose: () => void }) {
  return (
    <PointMenu at={at} onClose={onClose}>
      {(close) => (
        <>
          <button type="button" role="menuitem" className="mi" onClick={() => { close(); void useApp.getState().open(sessionId); }}>
            <Icon name="arrow" size="sm" /><span className="trunc">{t('groups.open')}</span>
          </button>
          <button type="button" role="menuitem" className="mi" onClick={() => { close(); useApp.getState().startRename(sessionId, 'side'); }}>
            <Icon name="pencil" size="sm" /><span className="trunc">{t('session.rename')}</span>
            <span className="end"><kbd>F2</kbd></span>
          </button>
          <hr />
          <MoveItems sessionId={sessionId} close={close} />
          <hr />
          <RemovalItems id={sessionId} close={close} />
        </>
      )}
    </PointMenu>
  );
}

/** The name of a group being made or renamed: Enter keeps it, Escape or leaving drops it. */
function NameField({ initial, onDone }: { initial: string; onDone: (name: string | null) => void }) {
  const [name, setName] = useState(initial);
  const done = useRef(false);
  const finish = (value: string | null) => {
    if (done.current) return;
    done.current = true;
    onDone(value);
  };
  return (
    <input
      className="input pgrp-in"
      autoFocus
      maxLength={60}
      placeholder={t('groups.namePlaceholder')}
      aria-label={t('groups.namePlaceholder')}
      value={name}
      onFocus={(e) => e.currentTarget.select()}
      onChange={(e) => setName(e.target.value)}
      onKeyDown={(e) => {
        if (e.key === 'Enter') finish(name.trim() || null);
        if (e.key === 'Escape') finish(null);
      }}
      onBlur={() => finish(name.trim() || null)}
    />
  );
}

/** The field for a new group, at the end of the groups. */
export function NewGroupField() {
  const creating = useGroups((s) => s.creating);
  if (!creating) return null;
  return (
    <div className="pgrp-h is-edit">
      <span className="pgrp-ic"><Icon name="folder" size="sm" /></span>
      <NameField initial="" onDone={(name) => (name ? void useGroups.getState().create(name) : useGroups.getState().stopCreate())} />
    </div>
  );
}

/** The quiet entry that starts a new group. */
export function NewGroupEntry() {
  const creating = useGroups((s) => s.creating);
  if (remoteClient || creating) return null;
  return (
    <button type="button" className="pgrp-new" onClick={() => useGroups.getState().startCreate()}>
      <span className="pgrp-ic"><Icon name="plus" size="xs" /></span><span className="trunc">{t('groups.new')}</span>
    </button>
  );
}

function GroupMenu({ group, first, last }: { group: ProjectGroup; first: boolean; last: boolean }) {
  const g = useGroups.getState();
  const projectPath = useApp((s) => s.projectPath);
  return (
    <Menu
      trigger={(p) => (
        <button type="button" className="pgrp-more btn btn-ghost btn-icon btn-sm" aria-label={t('groups.menu', { name: group.name })} data-tip={t('groups.menu', { name: group.name })} {...p}>
          <Icon name="dots" size="sm" />
        </button>
      )}
    >
      {(close) => (
        <>
          <button type="button" role="menuitem" className="mi" disabled={!projectPath} onClick={() => { close(); g.newSessionIn(group.id); }}>
            <Icon name="plus" size="sm" /><span className="trunc">{t('groups.newSession')}</span>
          </button>
          <hr />
          <button type="button" role="menuitem" className="mi" onClick={() => { close(); g.startRename(group.id); }}>
            <Icon name="pencil" size="sm" /><span className="trunc">{t('groups.rename')}</span>
          </button>
          {!first && (
            <button type="button" role="menuitem" className="mi" onClick={() => { close(); g.shift(group.id, -1); }}>
              <Icon name="up" size="sm" /><span className="trunc">{t('groups.moveUp')}</span>
            </button>
          )}
          {!last && (
            <button type="button" role="menuitem" className="mi" onClick={() => { close(); g.shift(group.id, 1); }}>
              <Icon name="down" size="sm" /><span className="trunc">{t('groups.moveDown')}</span>
            </button>
          )}
          <hr />
          <button type="button" role="menuitem" className="mi is-danger" onClick={() => { close(); g.askDelete(group.id); }}>
            <Icon name="trash" size="sm" /><span className="trunc">{t('groups.delete')}</span>
          </button>
        </>
      )}
    </Menu>
  );
}

/**
 * One group: its header, then its rows unless folded. A folded group still shows when a
 * session in it waits for the user. While searching every group with a match is open.
 */
export function GroupSection({ group, count, waiting, searching, first, last, over, children }: { group: ProjectGroup; count: number; waiting: boolean; searching: boolean; first: boolean; last: boolean; over: boolean; children: ReactNode }) {
  const renaming = useGroups((s) => s.renaming === group.id);
  const open = searching || !group.collapsed;
  return (
    <div role="group" aria-label={group.name} className={cx('pgrp', over && 'is-over')} data-drop={group.id}>
      {renaming ? (
        <div className="pgrp-h is-edit">
          <span className="pgrp-ic"><Icon name="folder" size="sm" /></span>
          <NameField initial={group.name} onDone={(name) => (name ? useGroups.getState().rename(group.id, name) : useGroups.getState().startRename(null))} />
        </div>
      ) : (
        <div className="pgrp-h">
          <button type="button" className="pgrp-t" aria-expanded={open} onClick={() => !searching && useGroups.getState().setCollapsed(group.id, open)}>
            <span className="pgrp-ic"><Icon name={open ? 'down' : 'right'} size="xs" /></span>
            <span className="trunc">{group.name}</span>
            {!open && waiting && <span className="st wait" role="img" aria-label={t('groups.waiting')} data-tip={t('groups.waiting')} />}
            {count > 0 && <span className="n">{count}</span>}
          </button>
          {!remoteClient && <GroupMenu group={group} first={first} last={last} />}
        </div>
      )}
      {open && (count > 0 ? children : !searching && <div className="pgrp-empty">{t('groups.empty')}</div>)}
    </div>
  );
}

export function DeleteGroupDialog() {
  const deleting = useGroups((s) => s.deleting);
  const group = useGroups((s) => s.groups.find((g) => g.id === s.deleting));
  if (!deleting || !group) return null;
  const { askDelete, remove } = useGroups.getState();
  return (
    <Modal
      title={t('groups.deleteTitle', { name: group.name })}
      onClose={() => askDelete(null)}
      footer={
        <>
          <button type="button" className="btn btn-secondary" onClick={() => askDelete(null)}>{t('common.cancel')}</button>
          <button type="button" className="btn btn-danger" onClick={() => remove(group.id)}>{t('groups.deleteConfirm')}</button>
        </>
      }
    >
      <p className="t2">{t('groups.deleteText')}</p>
    </Modal>
  );
}

/** How far the pointer moves before a press on a row becomes a drag, in pixels. */
const DRAG_START = 6;

/**
 * Dragging session rows onto a group, or onto the list below the groups to take them out.
 * Returns the props for the list element and what is dragged now.
 */
export function useRowDrag() {
  const [drag, setDrag] = useState<{ id: string; title: string; x: number; y: number; over: string | null } | null>(null);
  const press = useRef<{ id: string; title: string; x: number; y: number; pointer: number; moved: boolean } | null>(null);

  useEffect(() => {
    const target = (x: number, y: number) => {
      const el = document.elementFromPoint(x, y)?.closest<HTMLElement>('[data-drop]');
      return el ? (el.dataset.drop ?? '') : null;
    };
    const move = (e: PointerEvent) => {
      const p = press.current;
      if (!p || e.pointerId !== p.pointer) return;
      if (!p.moved && Math.hypot(e.clientX - p.x, e.clientY - p.y) < DRAG_START) return;
      p.moved = true;
      setDrag({ id: p.id, title: p.title, x: e.clientX, y: e.clientY, over: target(e.clientX, e.clientY) });
    };
    const up = (e: PointerEvent) => {
      const p = press.current;
      if (!p || e.pointerId !== p.pointer) return;
      press.current = null;
      if (!p.moved) return;
      setDrag(null);
      // The press ends in a click on whatever is under it: a drag is not a click.
      const swallow = (c: MouseEvent) => {
        c.stopPropagation();
        c.preventDefault();
      };
      window.addEventListener('click', swallow, { capture: true, once: true });
      setTimeout(() => window.removeEventListener('click', swallow, { capture: true }), 0);
      const over = target(e.clientX, e.clientY);
      if (over === null) return;
      const session = useApp.getState().summaries.find((s) => s.id === p.id);
      const groups = useGroups.getState().groups;
      const now = session?.group_id && groups.some((g) => g.id === session.group_id) ? session.group_id : '';
      if (over !== now) useGroups.getState().moveSession(p.id, over || null);
    };
    const cancel = () => {
      press.current = null;
      setDrag(null);
    };
    const key = (e: KeyboardEvent) => e.key === 'Escape' && cancel();
    window.addEventListener('pointermove', move);
    window.addEventListener('pointerup', up);
    window.addEventListener('pointercancel', cancel);
    window.addEventListener('keydown', key);
    return () => {
      window.removeEventListener('pointermove', move);
      window.removeEventListener('pointerup', up);
      window.removeEventListener('pointercancel', cancel);
      window.removeEventListener('keydown', key);
    };
  }, []);

  const onPointerDown = (e: ReactPointerEvent) => {
    if (remoteClient || e.button !== 0) return;
    const row = (e.target as HTMLElement).closest<HTMLElement>('[data-sid]');
    if (!row) return;
    press.current = { id: row.dataset.sid!, title: row.dataset.title ?? '', x: e.clientX, y: e.clientY, pointer: e.pointerId, moved: false };
  };

  const ghost = drag
    ? createPortal(
        <div className="pgrp-ghost" style={{ left: drag.x + 12, top: drag.y + 8 }} aria-hidden="true">
          <Icon name="queue" size="xs" /><span className="trunc">{drag.title}</span>
        </div>,
        document.body,
      )
    : null;
  return { drag, onPointerDown, ghost };
}

const groupCommand = (id: string, run: (g: ProjectGroup) => void) => (): AppCommand[] =>
  useGroups.getState().groups.map((g) => ({ id: `${id}:${g.id}`, title: () => g.name, group: 'actions', icon: 'folder', run: () => run(g) }));

/** The projects a session can move to, and "no project". */
const moveChoices = (sessionId: string): AppCommand[] => [
  ...groupCommand('groups.move', (g) => useGroups.getState().moveSession(sessionId, g.id))(),
  { id: 'groups.move:none', title: () => t('groups.none'), group: 'actions', icon: 'minus', run: () => useGroups.getState().moveSession(sessionId, null) },
  { id: 'groups.move:new', title: () => t('groups.new'), group: 'actions', icon: 'plus', run: () => useGroups.getState().startCreate() },
];

/** Palette commands: a new project, moving the open session, renaming and deleting. */
export function installGroupCommands() {
  const local = () => !remoteClient;
  const some = () => local() && useGroups.getState().groups.length > 0;
  register({ id: 'groups.new', title: () => t('groups.new'), group: 'actions', icon: 'folder', keywords: () => t('groups.keywords'), when: local, run: () => useGroups.getState().startCreate() });
  register({
    id: 'groups.move',
    title: () => t('groups.moveTo'),
    group: 'actions',
    icon: 'folder',
    keywords: () => t('groups.keywords'),
    when: () => some() && useApp.getState().view === 'session' && !!useApp.getState().activeId,
    children: () => moveChoices(useApp.getState().activeId!),
  });
  register({ id: 'groups.rename', title: () => t('groups.renameCmd'), group: 'actions', icon: 'pencil', keywords: () => t('groups.keywords'), when: some, children: groupCommand('groups.rename', (g) => useGroups.getState().startRename(g.id)) });
  register({ id: 'groups.delete', title: () => t('groups.delete'), group: 'actions', icon: 'trash', keywords: () => t('groups.keywords'), when: some, children: groupCommand('groups.delete', (g) => useGroups.getState().askDelete(g.id)) });
}

/** Opens the palette on the list of projects to move the session to. */
export function showMoveToGroup(sessionId: string) {
  usePalette.getState().show({ title: t('groups.moveTo'), load: () => moveChoices(sessionId) });
}
