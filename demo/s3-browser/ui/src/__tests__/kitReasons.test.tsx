// A control that is off names its reason in text a screen reader reads, and a toggle that opens a layer says if it is open.
import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import { Button, DrawerToggle } from '../kit/Button';
import { MenuButton } from '../kit/Menu';

test('a disabled Button with a reason is described by it, and a tooltip shows it to the mouse', () => {
  render(<Button isDisabled reason="This account cannot delete here">Delete</Button>);
  const b = screen.getByRole('button', { name: 'Delete' });
  expect(b).toBeDisabled();
  expect(b).toHaveAccessibleDescription('This account cannot delete here');
  expect(b.closest('[title]')).toHaveAttribute('title', 'This account cannot delete here');
});

test('an enabled Button ignores its reason', () => {
  render(<Button reason="never shown">Delete</Button>);
  const b = screen.getByRole('button', { name: 'Delete' });
  expect(b).not.toHaveAccessibleDescription();
  expect(b.closest('[title]')).toBeNull();
});

test('a disabled menu item with a reason shows it as the description of the item', async () => {
  render(
    <MenuButton
      label="a.zip Menu"
      icon="more"
      sections={[[{ id: 'del', label: 'Delete', isDisabled: true, reason: 'This account cannot delete here', onAction: vi.fn() }, { id: 'dl', label: 'Download', onAction: vi.fn() }]]}
    />,
  );
  await userEvent.setup().click(screen.getByRole('button', { name: 'a.zip Menu' }));
  const menu = await screen.findByRole('menu');
  const del = within(menu).getByRole('menuitem', { name: 'Delete' });
  expect(del).toHaveAttribute('aria-disabled', 'true');
  expect(del).toHaveAccessibleDescription('This account cannot delete here');
  expect(within(menu).getByRole('menuitem', { name: 'Download' })).not.toHaveAccessibleDescription();
});

test('a DrawerToggle says whether its drawer is open', () => {
  const { rerender } = render(<DrawerToggle label="Buckets" isOpen={false} onPress={vi.fn()} />);
  expect(screen.getByRole('button', { name: 'Buckets' })).toHaveAttribute('aria-expanded', 'false');
  rerender(<DrawerToggle label="Buckets" isOpen onPress={vi.fn()} />);
  expect(screen.getByRole('button', { name: 'Buckets' })).toHaveAttribute('aria-expanded', 'true');
});

// jsdom has no layout: the rule that the current crumb may shrink is read from the style sheet.
test('the current crumb of the path bar may shrink, so it never leaves the bar', () => {
  const css = readFileSync(join(__dirname, '..', 'kit', 'kit.css'), 'utf8');
  const rule = /\.kit-path__item:last-child\s*\{([^}]*)\}/.exec(css)?.[1] ?? '';
  expect(rule).not.toMatch(/flex-shrink:\s*0/);
});
