// R17-K: Enter in a text field of an action dialog runs its action when the action is enabled: one rule in the kit.
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import { ActionDialog } from '../kit/ActionDialog';

const dialog = (action: Partial<{ variant: 'suggested' | 'destructive'; isDisabled: boolean; isPending: boolean }>, onPress = vi.fn(), field = <input aria-label="Name" />) =>
  render(
    <ActionDialog title="Add Rule" onEscape={vi.fn()} target={{ kind: 'New', name: 'Rule' }} action={{ label: 'Add Rule', onPress, ...action }}>
      {field}
      <textarea aria-label="Notes" />
    </ActionDialog>,
  );

test('Enter in a text field runs a suggested action once', async () => {
  const onPress = vi.fn();
  dialog({}, onPress);
  await userEvent.setup().type(screen.getByRole('textbox', { name: 'Name' }), 'abc{Enter}');
  expect(onPress).toHaveBeenCalledTimes(1);
});

test('Enter in a text field runs a red action too: its effect is on the dialog', async () => {
  const onPress = vi.fn();
  dialog({ variant: 'destructive' }, onPress);
  await userEvent.setup().type(screen.getByRole('textbox', { name: 'Name' }), 'abc{Enter}');
  expect(onPress).toHaveBeenCalledTimes(1);
});

test('Enter does nothing while the action is disabled or pending', async () => {
  const onPress = vi.fn();
  const user = userEvent.setup();
  const { unmount } = dialog({ isDisabled: true }, onPress);
  await user.type(screen.getByRole('textbox', { name: 'Name' }), '{Enter}');
  unmount();
  dialog({ isPending: true, variant: 'destructive' }, onPress);
  await user.type(screen.getByRole('textbox', { name: 'Name' }), '{Enter}');
  expect(onPress).not.toHaveBeenCalled();
});

test('Enter in a text area is a new line, not a run', async () => {
  const onPress = vi.fn();
  dialog({ variant: 'destructive' }, onPress);
  await userEvent.setup().type(screen.getByRole('textbox', { name: 'Notes' }), 'a{Enter}b');
  expect(onPress).not.toHaveBeenCalled();
});

test('a field that takes Enter itself (a search box) does not run the action', async () => {
  const onPress = vi.fn();
  dialog({ variant: 'destructive' }, onPress, <input aria-label="Search" onKeyDown={(e) => e.key === 'Enter' && e.preventDefault()} />);
  await userEvent.setup().type(screen.getByRole('textbox', { name: 'Search' }), 'abc{Enter}');
  expect(onPress).not.toHaveBeenCalled();
});
