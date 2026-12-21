/** R1-41: the classic docs search opens a result with the keyboard, and its clear button has the 24 px target. */
import { fireEvent, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import DocSearch from '../components/DocSearch';
import { buildDocsBundle } from '../docsBundle';
import ThemeProvider from '../ThemeProvider';

const BUNDLE = buildDocsBundle({
  manifest: { groups: [{ id: 'Guides', tagline: 'How to.' }], docs: [{ path: 'lifecycle', group: 'Guides', order: 0 }, { path: 'lifecycle-more', group: 'Guides', order: 1 }] },
  docs: [
    { path: 'lifecycle', content: '# Lifecycle rules\nExpire old objects.' },
    { path: 'lifecycle-more', content: '# Lifecycle examples\nMore lifecycle text.' },
  ],
});

function setup() {
  const onSelect = vi.fn();
  render(
    <ThemeProvider>
      <DocSearch docs={BUNDLE.docs} onSelect={onSelect} />
    </ThemeProvider>,
  );
  return { onSelect, user: userEvent.setup() };
}

test('Arrow Down then Enter opens the first result; Arrow Up returns to the field', async () => {
  const { onSelect, user } = setup();
  await user.type(screen.getByRole('textbox', { name: 'Search the docs' }), 'lifecycle');
  await user.keyboard('{ArrowDown}');
  const first = document.activeElement as HTMLElement;
  expect(first.tagName).toBe('BUTTON');
  await user.keyboard('{ArrowDown}{ArrowUp}{ArrowUp}');
  expect(screen.getByRole('textbox', { name: 'Search the docs' })).toHaveFocus();
  await user.keyboard('{ArrowDown}{Enter}');
  expect(onSelect).toHaveBeenCalledTimes(1);
});

test('Enter in the field opens the best result', async () => {
  const { onSelect, user } = setup();
  await user.type(screen.getByRole('textbox', { name: 'Search the docs' }), 'lifecycle{Enter}');
  expect(onSelect).toHaveBeenCalledTimes(1);
});

test('the clear button carries the minimum-target class', async () => {
  const { user } = setup();
  await user.type(screen.getByRole('textbox', { name: 'Search the docs' }), 'life');
  expect(screen.getByRole('button', { name: 'Clear the search' })).toHaveClass('dg-icon-target');
});

test('a blur timer pending at unmount sets no state; a refocus cancels it', () => {
  vi.useFakeTimers();
  try {
    const spy = vi.spyOn(console, 'error').mockImplementation(() => {});
    const { unmount } = render(
      <ThemeProvider>
        <DocSearch docs={BUNDLE.docs} onSelect={vi.fn()} />
      </ThemeProvider>,
    );
    const field = screen.getByRole('textbox', { name: 'Search the docs' });
    fireEvent.focus(field);
    const timers = vi.spyOn(window, 'setTimeout');
    const cleared = vi.spyOn(window, 'clearTimeout');
    const blurIds = () => timers.mock.calls.flatMap((c, i) => (c[1] === 200 ? [timers.mock.results[i].value] : []));
    fireEvent.blur(field);
    expect(blurIds()).toHaveLength(1);
    fireEvent.focus(field);
    expect(cleared).toHaveBeenCalledWith(blurIds()[0]);
    fireEvent.blur(field);
    expect(blurIds()).toHaveLength(2);
    unmount();
    expect(cleared).toHaveBeenCalledWith(blurIds()[1]);
    vi.runAllTimers();
    expect(spy).not.toHaveBeenCalled();
    spy.mockRestore();
    timers.mockRestore();
    cleared.mockRestore();
  } finally {
    vi.useRealTimers();
  }
});
