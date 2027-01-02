/**
 * The keyboard shortcuts of the new interface, as its shortcuts dialog lists
 * them: only keys that work on that screen (e2e/render-check presses each). Pure.
 */
export interface ShortcutGroup {
  title: string;
  rows: Array<{ keys: string[]; what: string }>;
}

/** The screens of the new interface that have shortcuts. */
export type NextScreenName = 'objects' | 'settings' | 'docs';

export function shortcutGroups(screen: NextScreenName, mod: string, canAdmin: boolean): ShortcutGroup[] {
  const general: ShortcutGroup = {
    title: 'General',
    rows: [
      { keys: [mod, 'K'], what: 'Go To…' },
      ...(canAdmin ? [{ keys: [mod, ','], what: 'Open Settings' }] : []),
      { keys: [mod, '/'], what: 'Open Help' },
      { keys: ['?'], what: 'Show Keyboard Shortcuts' },
    ],
  };
  if (screen === 'docs') return [general];
  if (screen === 'settings') return [general, { title: 'Settings', rows: [{ keys: [mod, 'Z'], what: 'Undo the Last Removal' }] }];
  return [
    general,
    {
      title: 'Objects',
      rows: [
        { keys: ['↑', '↓'], what: 'Move Between Rows' },
        { keys: ['Home', 'End'], what: 'Go to the First or Last Row' },
        { keys: ['Enter', '→'], what: 'Open a Folder or Show Details' },
        { keys: ['←', 'Backspace'], what: 'Go Up One Folder' },
        { keys: ['/'], what: 'Filter This Folder' },
        { keys: ['Space'], what: 'Select or Deselect the Row' },
        { keys: ['Shift', '↑ ↓'], what: 'Extend the Selection' },
        { keys: [mod, 'A'], what: 'Select All Rows' },
        { keys: ['A'], what: 'Go to the Actions for the Selection' },
        { keys: [mod, 'Z'], what: 'Undo a Delete' },
        { keys: ['Esc'], what: 'Leave Selection, Close Details, or Go Up' },
      ],
    },
  ];
}

/** Go To…: ⌘K on Apple, Ctrl+K elsewhere; on Apple Ctrl+K also works, but not in a text field (it deletes to the line end there). */
export function isGoToKey(e: Pick<KeyboardEvent, 'key' | 'metaKey' | 'ctrlKey' | 'shiftKey' | 'altKey'>, apple: boolean, inText: boolean): boolean {
  if (e.key.toLowerCase() !== 'k' || e.shiftKey || e.altKey || (e.metaKey && e.ctrlKey)) return false;
  if (e.metaKey) return apple;
  return e.ctrlKey && !(apple && inText);
}

/** A: with rows selected, focus moves to the selection's action bar (the last tab stop of the page). */
export function isActionBarKey(e: Pick<KeyboardEvent, 'key' | 'metaKey' | 'ctrlKey' | 'shiftKey' | 'altKey'>): boolean {
  return e.key.toLowerCase() === 'a' && !e.metaKey && !e.ctrlKey && !e.shiftKey && !e.altKey;
}
