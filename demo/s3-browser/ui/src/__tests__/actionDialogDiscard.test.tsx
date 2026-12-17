// R1-07: Escape on a form with typed input asks before it discards.
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import { ActionDialog } from '../kit/ActionDialog';

const form = (onEscape: () => void, extra: object = {}) => (
  <ActionDialog title="New Rule" onEscape={onEscape} cancel={{ label: 'Cancel', onPress: onEscape }} action={{ label: 'Add Rule', onPress: vi.fn() }} {...extra}>
    <input aria-label="Name" />
  </ActionDialog>
);

test('Escape on an untouched form closes it at once', async () => {
  const close = vi.fn();
  render(form(close));
  await userEvent.keyboard('{Escape}');
  expect(close).toHaveBeenCalledTimes(1);
});

test('Escape after typing asks first, keeps the input on "Keep Editing" and discards on "Discard"', async () => {
  const close = vi.fn();
  render(form(close));
  await userEvent.type(screen.getByLabelText('Name'), 'abc');
  await userEvent.keyboard('{Escape}');
  expect(close).not.toHaveBeenCalled();
  const ask = await screen.findByRole('alertdialog', { name: 'Discard Your Input?' });
  expect(screen.getByRole('button', { name: 'Keep Editing' })).toHaveFocus();
  await userEvent.keyboard('{Escape}');
  expect(close).not.toHaveBeenCalled();
  expect(ask).not.toBeInTheDocument();
  expect(screen.getByLabelText('Name')).toHaveValue('abc');
  await userEvent.keyboard('{Escape}');
  await userEvent.click(await screen.findByRole('button', { name: 'Discard' }));
  expect(close).toHaveBeenCalledTimes(1);
});

test('a dialog whose Escape keeps its input (a step back) is not asked', async () => {
  const close = vi.fn();
  render(form(close, { escapeKeepsInput: true }));
  await userEvent.type(screen.getByLabelText('Name'), 'abc');
  await userEvent.keyboard('{Escape}');
  expect(close).toHaveBeenCalledTimes(1);
});
