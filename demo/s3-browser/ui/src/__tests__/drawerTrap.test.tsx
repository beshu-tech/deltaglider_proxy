// A drawer keeps Tab inside it, and gives focus back to the toggle that opened it.
import { useState } from 'react';
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test } from 'vitest';
import { DrawerToggle } from '../kit/Button';
import { Drawer } from '../kit/Drawer';
import { trapTarget } from '../kit/logic';

test('trapTarget wraps at both ends and pulls in focus from outside', () => {
  const stops = ['a', 'b', 'c'];
  expect(trapTarget(stops, 'c', false)).toBe('a');
  expect(trapTarget(stops, 'a', true)).toBe('c');
  expect(trapTarget(stops, 'b', false)).toBeNull();
  expect(trapTarget(stops, null, false)).toBe('a');
  expect(trapTarget(stops, null, true)).toBe('c');
  expect(trapTarget([], null, false)).toBeNull();
});

function Page() {
  const [open, setOpen] = useState(false);
  return (
    <div>
      <DrawerToggle label="Buckets" isOpen={open} onPress={() => setOpen(true)} />
      <input aria-label="behind" />
      {open && (
        <Drawer onClose={() => setOpen(false)}>
          <a href="#one">One</a>
          <a href="#two" aria-current="page">Two</a>
        </Drawer>
      )}
    </div>
  );
}

test('Tab from the last row goes to the first, Shift+Tab back, and Esc returns focus to the toggle', async () => {
  const user = userEvent.setup();
  render(<Page />);
  const toggle = screen.getByRole('button', { name: 'Buckets' });
  await user.click(toggle);
  expect(screen.getByRole('link', { name: 'Two' })).toHaveFocus();
  await user.tab();
  expect(screen.getByRole('link', { name: 'One' })).toHaveFocus();
  await user.tab({ shift: true });
  expect(screen.getByRole('link', { name: 'Two' })).toHaveFocus();
  await user.tab();
  expect(screen.getByRole('link', { name: 'One' })).toHaveFocus();
  expect(screen.getByLabelText('behind')).not.toHaveFocus();
  await user.keyboard('{Escape}');
  expect(screen.queryByRole('link', { name: 'One' })).toBeNull();
  expect(toggle).toHaveFocus();
});
