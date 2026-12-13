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
      { keys: ['?'], what: 'Show the keyboard shortcuts' },
    ],
  };
  if (screen === 'settings') return [general, { title: 'Settings', rows: [{ keys: [mod, 'Z'], what: 'Undo a removal while its notice shows' }] }];
  return [
    general,
    {
      title: 'Objects',
      rows: [
        { keys: ['↑', '↓'], what: 'Move between rows' },
        { keys: ['Home', 'End'], what: 'Go to the first or the last row' },
        { keys: ['Enter', '→'], what: 'Open a folder, or show the details of an object' },
        { keys: ['←', 'Backspace'], what: 'Go up one folder' },
        { keys: ['/'], what: 'Filter this folder' },
        { keys: [mod, 'A'], what: 'Select all rows, from the table' },
        { keys: ['Esc'], what: 'Leave selection mode, or close the details; else go up one folder' },
      ],
    },
  ];
}
