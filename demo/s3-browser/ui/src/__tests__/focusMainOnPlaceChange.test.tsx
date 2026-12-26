// R29-4: a folder change from the keyboard (Enter, Esc, Backspace) must not drop focus to <body>.
import { act, render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import { useRef } from 'react';
import { useFocusMainOnPlaceChange } from '../focusOnNavigate';

function Page({ place, rows }: { place: string; rows: string[] }) {
  const main = useRef<HTMLElement>(null);
  useFocusMainOnPlaceChange(main, place);
  return (
    <>
      <a href="#x">Elsewhere</a>
      <main ref={main} tabIndex={-1} aria-label="Main">
        <div role="grid" aria-label="Objects">
          {rows.map((r) => <div key={r} role="row" tabIndex={0}>{r}</div>)}
        </div>
      </main>
    </>
  );
}

test('focus on a row that goes with the folder moves to the main region', async () => {
  const { rerender } = render(<Page place="b\0a/" rows={['one']} />);
  screen.getByRole('row', { name: 'one' }).focus();
  await act(async () => { rerender(<Page place="b\0a/c/" rows={['two']} />); });
  expect(document.activeElement).toBe(screen.getByLabelText('Main'));
});

test('focus that was lost already (the row left first) moves to the main region', async () => {
  const { rerender } = render(<Page place="b\0a/" rows={['one']} />);
  (document.activeElement as HTMLElement | null)?.blur();
  await act(async () => { rerender(<Page place="b\0" rows={['two']} />); });
  expect(document.activeElement).toBe(screen.getByLabelText('Main'));
});

test('focus on a control outside the list stays where it is', async () => {
  const { rerender } = render(<Page place="b\0a/" rows={['one']} />);
  screen.getByRole('link', { name: 'Elsewhere' }).focus();
  await act(async () => { rerender(<Page place="b\0" rows={['two']} />); });
  expect(document.activeElement).toBe(screen.getByRole('link', { name: 'Elsewhere' }));
});

test('the first place moves nothing', () => {
  render(<Page place="b\0" rows={['one']} />);
  expect(document.activeElement).toBe(document.body);
});
