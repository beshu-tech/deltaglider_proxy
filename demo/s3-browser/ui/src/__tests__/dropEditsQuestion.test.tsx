// R3-03: the end of a session (expired, sign out) asks before it drops open input, and asks once.
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import { ActionDialog } from '../kit/ActionDialog';
import { askBeforeDroppingEdits } from '../useUrlRouter';

const dialog = (close: () => void) => (
  <ActionDialog title="New User" onEscape={close} cancel={{ label: 'Cancel', onPress: close }} action={{ label: 'Create', onPress: vi.fn() }}>
    <input aria-label="Name" />
  </ActionDialog>
);

test('with nothing open the answer is yes at once', async () => {
  await expect(askBeforeDroppingEdits()).resolves.toBe(true);
});

test('a dialog with typed input asks: Keep Editing answers no, Discard answers yes and closes it', async () => {
  const close = vi.fn();
  render(dialog(close));
  await userEvent.type(screen.getByLabelText('Name'), 'abc');
  const first = askBeforeDroppingEdits();
  const second = askBeforeDroppingEdits();
  expect(second).toBe(first);
  await userEvent.click(await screen.findByRole('button', { name: 'Keep Editing' }));
  await expect(first).resolves.toBe(false);
  expect(close).not.toHaveBeenCalled();
  expect(screen.getByLabelText('Name')).toHaveValue('abc');
  const again = askBeforeDroppingEdits();
  await userEvent.click(await screen.findByRole('button', { name: 'Discard' }));
  await expect(again).resolves.toBe(true);
  expect(close).toHaveBeenCalledTimes(1);
});

test('a dialog whose own request is pending (stuck on a new sign-in) still asks before the session ends', async () => {
  render(
    <ActionDialog title="New User" onEscape={vi.fn()} cancel={{ label: 'Cancel', onPress: vi.fn() }} action={{ label: 'Create', onPress: vi.fn(), isPending: true }}>
      <input aria-label="Name" />
    </ActionDialog>,
  );
  await userEvent.type(screen.getByLabelText('Name'), 'abc');
  const answer = askBeforeDroppingEdits();
  await userEvent.click(await screen.findByRole('button', { name: 'Keep Editing' }));
  await expect(answer).resolves.toBe(false);
});
