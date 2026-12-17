import { act, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useRef, useState } from 'react';
import { expect, onTestFinished, test, vi } from 'vitest';
import { ReturnFocus, useFocusKeeper, useRevealFocus } from '../kit/focus';
import { ActionBar } from '../kit/Shell';
import { Button } from '../kit/Button';

/** A list whose rows each have a link and a Delete button; the delete lands later, as a refetch does. */
function List({ initial, lead }: { initial: string[]; lead?: boolean }) {
  const [items, setItems] = useState(initial);
  const root = useRef<HTMLDivElement>(null);
  useFocusKeeper(root);
  return (
    <div ref={root}>
      {lead && <a href="#top">Breadcrumb</a>}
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
      {lead && <button type="button">Add Item</button>}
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

test('an emptied list hands focus to the control after it, not to the first link of the page', async () => {
  const user = userEvent.setup();
  render(
    <List initial={['a']} lead />,
  );
  await user.click(screen.getByRole('button', { name: 'Delete a' }));
  await settle();
  expect(screen.getByRole('button', { name: 'Add Item' })).toHaveFocus();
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

/** A row delete confirmed in a modal outside the list: row and modal go together, the page stays inert a moment longer. */
function ListWithLayer() {
  const [items, setItems] = useState(['a', 'b', 'c']);
  const [asking, setAsking] = useState<string | null>(null);
  const [inert, setInert] = useState(false);
  const root = useRef<HTMLDivElement>(null);
  useFocusKeeper(root);
  return (
    <>
      {/* A modal makes the page behind it inert until it closes. */}
      <div ref={root} inert={inert}>
        {items.map((name) => (
          <div className="kit-row" key={name}>
            <button
              type="button"
              onClick={() => {
                setAsking(name);
                setInert(true);
              }}
            >{`Delete ${name}`}</button>
          </div>
        ))}
      </div>
      {asking && (
        <div role="dialog" aria-label="Delete">
          <button
            type="button"
            autoFocus
            onClick={() => {
              setItems((xs) => xs.filter((x) => x !== asking));
              setAsking(null);
              window.setTimeout(() => setInert(false), 10);
            }}
          >
            Confirm
          </button>
        </div>
      )}
    </>
  );
}

test('a row removed while a dialog has focus gets its neighbour focused when the dialog closes', async () => {
  // jsdom does not keep focus out of an inert tree; a browser does.
  const focus = HTMLElement.prototype.focus;
  const spy = vi.spyOn(HTMLElement.prototype, 'focus').mockImplementation(function (this: HTMLElement, o?: FocusOptions) {
    if (!this.closest('[inert]')) focus.call(this, o);
  });
  onTestFinished(() => spy.mockRestore());
  const user = userEvent.setup();
  render(<ListWithLayer />);
  await user.click(screen.getByRole('button', { name: 'Delete b' }));
  await user.click(screen.getByRole('button', { name: 'Confirm' }));
  await settle();
  expect(screen.getByRole('button', { name: 'Delete c' })).toHaveFocus();
});

test('a place the user left for another control is not taken back later', async () => {
  const user = userEvent.setup();
  render(
    <>
      <input aria-label="Filter" />
      <List initial={['a', 'b']} />
    </>,
  );
  await user.click(screen.getByRole('button', { name: 'Delete b' }));
  await user.click(screen.getByRole('textbox', { name: 'Filter' }));
  await settle();
  // The row went while the user typed; a later blur and a page change do not pull focus into the list.
  (document.activeElement as HTMLElement).blur();
  act(() => document.body.appendChild(document.createElement('div')));
  await settle();
  expect(document.body).toHaveFocus();
});

/** A layer that takes focus, then closes from a later task (as after a request). */
function Layer({ after }: { after?: () => void }) {
  const [open, setOpen] = useState(false);
  return (
    <>
      <button type="button" onClick={() => setOpen(true)}>Opener</button>
      <button type="button">Elsewhere</button>
      {open && (
        <div>
          <ReturnFocus />
          <button type="button" autoFocus onClick={() => window.setTimeout(() => { setOpen(false); after?.(); }, 10)}>Done</button>
        </div>
      )}
    </>
  );
}

test('a closed layer gives focus back to its opener even when nothing else does', async () => {
  const user = userEvent.setup();
  render(<Layer />);
  await user.click(screen.getByRole('button', { name: 'Opener' }));
  await user.click(screen.getByRole('button', { name: 'Done' }));
  await vi.waitFor(() => expect(screen.queryByRole('button', { name: 'Done' })).toBeNull());
  await vi.waitFor(() => expect(screen.getByRole('button', { name: 'Opener' })).toHaveFocus());
});

test('a closed layer leaves focus alone when the page already moved it', async () => {
  const user = userEvent.setup();
  render(<Layer after={() => screen.getByRole('button', { name: 'Elsewhere' }).focus()} />);
  await user.click(screen.getByRole('button', { name: 'Opener' }));
  await user.click(screen.getByRole('button', { name: 'Done' }));
  await vi.waitFor(() => expect(screen.queryByRole('button', { name: 'Done' })).toBeNull());
  await new Promise((r) => window.setTimeout(r, 30));
  expect(screen.getByRole('button', { name: 'Elsewhere' })).toHaveFocus();
});

test('focus on a native box or switch scrolls its whole row into view, not only the 1 px input', () => {
  const scroll = vi.fn();
  Element.prototype.scrollIntoView = scroll;
  onTestFinished(() => void delete (Element.prototype as { scrollIntoView?: unknown }).scrollIntoView);
  function Rows() {
    useRevealFocus();
    return (
      <div>
        <label className="kit-row" data-testid="row">
          <input type="checkbox" aria-label="Default" />
        </label>
        <button type="button">Plain</button>
      </div>
    );
  }
  render(<Rows />);
  act(() => screen.getByRole('checkbox', { name: 'Default' }).focus());
  expect(scroll).toHaveBeenCalledTimes(1);
  expect(scroll.mock.contexts[0]).toBe(screen.getByTestId('row'));
  expect(scroll).toHaveBeenCalledWith({ block: 'nearest' });
  act(() => screen.getByRole('button', { name: 'Plain' }).focus());
  expect(scroll.mock.contexts[1]).toBe(screen.getByRole('button', { name: 'Plain' }));
});

test('the selection bar is a named landmark (R1-37)', () => {
  render(<ActionBar label="Actions for Selection"><Button>Delete</Button></ActionBar>);
  expect(screen.getByRole('region', { name: 'Selection' })).toContainElement(screen.getByRole('toolbar', { name: 'Actions for Selection' }));
});
