import { render, screen, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test, vi } from 'vitest';
import ShortcutsDialog from '../next/ShortcutsDialog';
import { shortcutGroups } from '../next/shortcuts';

test('each screen lists the general keys and its own', () => {
  expect(shortcutGroups('settings', 'Ctrl', true).map((g) => g.title)).toEqual(['General', 'Settings']);
  expect(shortcutGroups('objects', 'Ctrl', true).map((g) => g.title)).toEqual(['General', 'Objects']);
});

test('the list uses the words of the new interface, never the classic terms', () => {
  const words = JSON.stringify(shortcutGroups('objects', 'Ctrl', true));
  for (const classic of ['inspector', 'palette', 'dirty', 'Docs', '"S"']) expect(words).not.toContain(classic);
});

test('the dialog is a kit dialog titled Keyboard Shortcuts, with each key in a kbd', () => {
  render(<ShortcutsDialog screen="objects" canAdmin onClose={vi.fn()} />);
  const dialog = screen.getByRole('dialog', { name: 'Keyboard Shortcuts' });
  expect(within(dialog).getByText('Filter This Folder')).toBeInTheDocument();
  expect(dialog.querySelectorAll('kbd').length).toBeGreaterThan(10);
});

test('the new screens open the kit shortcuts dialog, not the classic one', () => {
  const app = readFileSync(join(__dirname, '..', 'App.tsx'), 'utf8');
  const next = app.slice(app.indexOf('if (nextScreen) {'), app.indexOf('let content: ReactNode;'));
  expect(next).toContain('<NextFrameScreen');
  expect(next).not.toContain('<ShortcutsHelp');
  expect(next.match(/<ShortcutsDialog screen=\{nextScreen\}/g)).toHaveLength(1);
});

test('a non-admin sees no Settings entry in either shortcut list (R3-20)', async () => {
  expect(JSON.stringify(shortcutGroups('objects', 'Ctrl', false))).not.toContain('Settings');
  expect(JSON.stringify(shortcutGroups('objects', 'Ctrl', true))).toContain('Open Settings');
  const { default: ShortcutsHelp } = await import('../components/ShortcutsHelp');
  const { unmount } = render(<ShortcutsHelp open canAdmin={false} onClose={vi.fn()} />);
  expect(document.body.textContent).not.toMatch(/Settings|palette/);
  unmount();
  render(<ShortcutsHelp open canAdmin onClose={vi.fn()} />);
  expect(document.body.textContent).toMatch(/Open Settings/);
});

test('the Objects list names the keys that select and the key that undoes a delete (R39-2, R39-5)', () => {
  const rows = shortcutGroups('objects', 'Ctrl', true).find((g) => g.title === 'Objects')!.rows;
  expect(rows).toContainEqual({ keys: ['Space'], what: 'Select or Deselect the Row' });
  expect(rows).toContainEqual({ keys: ['Shift', '↑ ↓'], what: 'Extend the Selection' });
  expect(rows).toContainEqual({ keys: ['Ctrl', 'Z'], what: 'Undo a Delete' });
  // R65-3: the action bar is the last tab stop, so the list names the key that reaches it.
  expect(rows).toContainEqual({ keys: ['A'], what: 'Go to the Actions for the Selection' });
});
