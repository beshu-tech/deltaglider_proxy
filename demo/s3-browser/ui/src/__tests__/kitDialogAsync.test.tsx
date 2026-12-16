import { act, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import { Dialog } from '../kit/Dialog';

function deferred() {
  let resolve!: (v: string | null) => void;
  const promise = new Promise<string | null>((r) => (resolve = r));
  return { promise, resolve };
}

test('an action that returns a promise keeps the dialog open and busy, and runs once', async () => {
  const work = deferred();
  const onAction = vi.fn(() => work.promise);
  const user = userEvent.setup();
  render(<Dialog isOpen onCancel={vi.fn()} title="Delete User x?" actionLabel="Delete User" busyLabel="Deleting…" destructive target={{ kind: 'User', name: 'x' }} onAction={onAction} />);
  await user.click(screen.getByRole('button', { name: 'Delete User' }));
  const busy = screen.getByRole('button', { name: 'Deleting…' });
  // A pending button keeps focus: a disabled one drops it to the page, and the dialog cannot hand it back.
  expect(busy).toHaveFocus();
  expect(busy).toHaveAttribute('aria-disabled', 'true');
  // No announcement that points at the button by id: it outlives the dialog and fails axe (role-img-alt).
  await act(() => new Promise((r) => setTimeout(r, 300)));
  expect(document.querySelector('[data-live-announcer] [aria-labelledby]')).toBeNull();
  // The dialog's form says it is busy (react-aria's dialog element takes no aria-busy).
  expect(screen.getByRole('alertdialog').querySelector('form')).toHaveAttribute('aria-busy', 'true');
  expect(screen.getByRole('button', { name: 'Cancel' })).toBeDisabled();
  await user.click(busy);
  await user.keyboard('{Enter}');
  expect(onAction).toHaveBeenCalledTimes(1);
  await act(async () => work.resolve('You do not have permission to do this. Ask an administrator for access.'));
  expect(screen.getByRole('alert')).toHaveTextContent('You do not have permission');
  expect(screen.getByRole('alertdialog').querySelector('form')).not.toHaveAttribute('aria-busy');
  expect(screen.getByRole('button', { name: 'Delete User' })).toBeEnabled();
});

test('a confirmation is an alertdialog; a message or a reference with only Close is a dialog', () => {
  const { rerender } = render(<Dialog isOpen onCancel={vi.fn()} title="Delete User x?" actionLabel="Delete User" destructive target={{ kind: 'User', name: 'x' }} onAction={vi.fn()} />);
  expect(screen.getByRole('alertdialog', { name: 'Delete User x?' })).toBeInTheDocument();
  rerender(<Dialog isOpen onCancel={vi.fn()} title="Keyboard Shortcuts">keys</Dialog>);
  expect(screen.getByRole('dialog', { name: 'Keyboard Shortcuts' })).toBeInTheDocument();
  expect(screen.queryByRole('alertdialog')).toBeNull();
});
