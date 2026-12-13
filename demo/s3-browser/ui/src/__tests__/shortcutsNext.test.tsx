import { render, screen, within } from '@testing-library/react';
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test, vi } from 'vitest';
import ShortcutsDialog from '../next/ShortcutsDialog';
import { shortcutGroups } from '../next/shortcuts';

test('each screen lists the general keys and its own', () => {
  expect(shortcutGroups('settings', 'Ctrl').map((g) => g.title)).toEqual(['General', 'Settings']);
  expect(shortcutGroups('objects', 'Ctrl').map((g) => g.title)).toEqual(['General', 'Objects']);
});

test('the list uses the words of the new interface, never the classic terms', () => {
  const words = JSON.stringify(shortcutGroups('objects', 'Ctrl'));
  for (const classic of ['inspector', 'palette', 'dirty', 'Docs', '"K"', '"S"']) expect(words).not.toContain(classic);
});

test('the dialog is a kit dialog titled Keyboard Shortcuts, with each key in a kbd', () => {
  render(<ShortcutsDialog screen="objects" onClose={vi.fn()} />);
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
