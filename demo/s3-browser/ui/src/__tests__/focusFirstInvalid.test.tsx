// A submit moves focus to the first invalid field one frame later, unless the user already took over.
import { render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import { focusFirstInvalid } from '../kit/focus';

const frame = () => new Promise<void>((r) => requestAnimationFrame(() => r()));

function Form() {
  return (
    <>
      <input aria-label="Current" aria-invalid="true" />
      <input aria-label="New" aria-invalid="true" />
    </>
  );
}

test('focus goes to the first invalid field', async () => {
  render(<Form />);
  focusFirstInvalid();
  await frame();
  await frame();
  expect(screen.getByLabelText('Current')).toHaveFocus();
});

test('an error that renders after the first frame still gets the focus (an async submit sets its state after the await)', async () => {
  const { rerender } = render(<input aria-label="Name" />);
  focusFirstInvalid();
  await frame();
  await frame();
  rerender(<input aria-label="Name" aria-invalid="true" />);
  await frame();
  await frame();
  expect(screen.getByLabelText('Name')).toHaveFocus();
});

test('a key or a press before the frame means the user took over: focus stays where they put it', async () => {
  render(<Form />);
  focusFirstInvalid();
  screen.getByLabelText('New').focus();
  window.dispatchEvent(new KeyboardEvent('keydown', { key: 'a' }));
  await frame();
  await frame();
  expect(screen.getByLabelText('New')).toHaveFocus();
});

test('focusPageTitle moves focus to the h1 of the page that replaced the sign-in (R3-23)', async () => {
  const { focusPageTitle } = await import('../kit/focus');
  const { rerender } = render(<h1 key="gate">Sign In</h1>);
  focusPageTitle();
  rerender(<h1 key="page">Objects</h1>);
  await frame();
  await frame();
  expect(screen.getByRole('heading', { name: 'Objects' })).toHaveFocus();
});

test('focusPageTitle skips the title of the sign-in that is still on the page and waits for the new one', async () => {
  const { focusPageTitle } = await import('../kit/focus');
  const { rerender } = render(<h1 key="gate">Sign In</h1>);
  focusPageTitle();
  await frame();
  expect(screen.getByRole('heading', { name: 'Sign In' })).not.toHaveFocus();
  rerender(<h1 key="page">Objects</h1>);
  await frame();
  await frame();
  expect(screen.getByRole('heading', { name: 'Objects' })).toHaveFocus();
});

test('focusDrawerStart focuses the first field of the open drawer, else its first control, never the frame (R2-14)', async () => {
  const { focusDrawerStart } = await import('../kit/focus');
  const { unmount } = render(
    <div className="ant-drawer-open" tabIndex={-1}>
      <div className="ant-drawer-body"><button>Menu item</button><input aria-label="Rule name" /></div>
    </div>,
  );
  focusDrawerStart();
  await frame();
  await frame();
  expect(screen.getByLabelText('Rule name')).toHaveFocus();
  unmount();
  render(
    <div className="ant-drawer-open" tabIndex={-1}>
      <div className="ant-drawer-body"><button>Dashboard</button></div>
    </div>,
  );
  focusDrawerStart();
  await frame();
  await frame();
  expect(screen.getByRole('button', { name: 'Dashboard' })).toHaveFocus();
});

test('focusDrawerStart leaves focus where it already is inside the drawer (a slow open must not steal a typed field)', async () => {
  const { focusDrawerStart } = await import('../kit/focus');
  render(
    <div className="ant-drawer-open" tabIndex={-1}>
      <div className="ant-drawer-body"><input aria-label="Rule name" /><input aria-label="Prefix" /></div>
    </div>,
  );
  screen.getByLabelText('Prefix').focus();
  focusDrawerStart();
  await frame();
  await frame();
  expect(screen.getByLabelText('Prefix')).toHaveFocus();
});
