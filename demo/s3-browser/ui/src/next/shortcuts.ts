/**
 * The keyboard shortcuts of the new interface, as its shortcuts dialog lists
 * them: only keys that work on that screen (e2e/render-check presses each). Pure.
 */
export interface ShortcutGroup {
  title: string;
  rows: Array<{ keys: string[]; what: string }>;
}

export function shortcutGroups(screen: 'objects' | 'settings', mod: string): ShortcutGroup[] {
  const general: ShortcutGroup = {
    title: 'General',
    rows: [
      { keys: [mod, ','], what: 'Open Settings' },
      { keys: [mod, '/'], what: 'Open Help' },
      { keys: ['?'], what: 'Show Keyboard Shortcuts' },
    ],
  };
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
        { keys: [mod, 'A'], what: 'Select All Rows' },
        { keys: ['Esc'], what: 'Leave Selection, Close Details, or Go Up' },
      ],
    },
  ];
}
