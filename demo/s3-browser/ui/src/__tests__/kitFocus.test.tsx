import { act, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useRef, useState } from 'react';
import { expect, test } from 'vitest';
import { useFocusKeeper } from '../kit/focus';

/** A list whose rows each have a link and a Delete button; the delete lands later, as a refetch does. */
function List({ initial }: { initial: string[] }) {
  const [items, setItems] = useState(initial);
  const root = useRef<HTMLDivElement>(null);
  useFocusKeeper(root);
  return (
    <div ref={root}>
      {items.length === 0 ? (
        <button type="button">New Item</button>
      ) : (
        <table>
          <tbody>
            {items.map((name) => (
              <tr key={name}>
                <td><a href={`#${name}`}>{name}</a></td>
                <td>
                  <button type="button" onClick={() => window.setTimeout(() => setItems((xs) => xs.filter((x) => x !== name)), 10)}>
                    {`Delete ${name}`}
                  </button>
                </td>
              </tr>
            ))}
          </tbody>
        </table>
      )}
    </div>
  );
}

const settle = () => act(() => new Promise((r) => window.setTimeout(r, 30)));

test('a deleted row hands focus to the same control of the next row, never to <body>', async () => {
  const user = userEvent.setup();
  render(<List initial={['a', 'b', 'c']} />);
  await user.click(screen.getByRole('button', { name: 'Delete b' }));
  await settle();
  expect(screen.getByRole('button', { name: 'Delete c' })).toHaveFocus();
});

test('the last row hands focus to the row before it; an emptied list to its first control', async () => {
  const user = userEvent.setup();
  render(<List initial={['a', 'b']} />);
  await user.click(screen.getByRole('button', { name: 'Delete b' }));
  await settle();
  expect(screen.getByRole('button', { name: 'Delete a' })).toHaveFocus();
  await user.click(screen.getByRole('button', { name: 'Delete a' }));
  await settle();
  expect(screen.getByRole('button', { name: 'New Item' })).toHaveFocus();
});

test('a press on empty space is not a removal: focus stays where the user put it', async () => {
  const user = userEvent.setup();
  render(<List initial={['a', 'b']} />);
  const del = screen.getByRole('button', { name: 'Delete a' });
  await user.click(del);
  (document.activeElement as HTMLElement).blur();
  await settle();
  expect(document.body).toHaveFocus();
});
