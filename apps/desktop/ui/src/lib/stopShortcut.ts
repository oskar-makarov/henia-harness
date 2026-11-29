/** Henia's stop gesture. Plain Escape belongs to menus and dialogs; CLI terminals
 * and embedded pages keep their own shortcuts. */
export function isStopShortcut(e: Pick<KeyboardEvent, 'key' | 'ctrlKey' | 'altKey' | 'metaKey' | 'shiftKey' | 'repeat' | 'isComposing' | 'defaultPrevented'>): boolean {
  return e.key === 'Escape' && e.ctrlKey && !e.altKey && !e.metaKey && !e.shiftKey && !e.repeat && !e.isComposing && !e.defaultPrevented;
}
