// R1-07: Escape on a form with typed input asks before it discards.
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { expect, test, vi } from 'vitest';
import { pendingLeaveQuestion } from '../leaveGuard';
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

// R2-06: the question compares with the start values.
test('typing a value and clearing it again closes with no question', async () => {
  const close = vi.fn();
  render(form(close));
  const name = screen.getByLabelText('Name');
  await userEvent.type(name, 'abc');
  await userEvent.clear(name);
  await userEvent.keyboard('{Escape}');
  expect(close).toHaveBeenCalledTimes(1);
});

test('a field that starts with a value asks only when the value differs', async () => {
  const close = vi.fn();
  render(
    <ActionDialog title="Edit" onEscape={close} action={{ label: 'Save', onPress: vi.fn() }}>
      <input aria-label="Name" defaultValue="abc" />
    </ActionDialog>,
  );
  await userEvent.keyboard('{Escape}');
  expect(close).toHaveBeenCalledTimes(1);
});

test('a button that adds a field counts as a change; the text names the dialog, not "Dialog"', async () => {
  const close = vi.fn();
  function Rows() {
    const [rows, setRows] = useState(1);
    return (
      <ActionDialog title="New Rule" onEscape={close} action={{ label: 'Add Rule', onPress: vi.fn() }}>
        {Array.from({ length: rows }, (_, i) => (
          <input key={i} aria-label={`Header ${i}`} />
        ))}
        <button type="button" onClick={() => setRows(rows + 1)}>Add Header</button>
      </ActionDialog>
    );
  }
  render(<Rows />);
  await userEvent.click(screen.getByRole('button', { name: 'Add Header' }));
  await userEvent.keyboard('{Escape}');
  const ask = await screen.findByRole('alertdialog', { name: 'Discard Your Input?' });
  expect(ask).toHaveTextContent('New Rule');
  expect(ask).not.toHaveTextContent('Dialog New Rule');
  expect(close).not.toHaveBeenCalled();
});

// R2-02: the browser Back button asks too, and a reload gets the browser's prompt.
test('browser Back after typing asks first; Keep Editing stays, Discard closes and goes', async () => {
  const close = vi.fn();
  render(form(close));
  await userEvent.type(screen.getByLabelText('Name'), 'abc');
  const answer = pendingLeaveQuestion();
  expect(answer).not.toBeNull();
  const settled = vi.fn();
  void answer!.then(settled);
  await screen.findByRole('alertdialog', { name: 'Discard Your Input?' });
  await userEvent.click(screen.getByRole('button', { name: 'Keep Editing' }));
  await vi.waitFor(() => expect(settled).toHaveBeenCalledWith(false));
  expect(close).not.toHaveBeenCalled();
  const again = pendingLeaveQuestion();
  const settled2 = vi.fn();
  void again!.then(settled2);
  await userEvent.click(await screen.findByRole('button', { name: 'Discard' }));
  await vi.waitFor(() => expect(settled2).toHaveBeenCalledWith(true));
  expect(close).toHaveBeenCalledTimes(1);
});

test('with nothing typed, Back is not held, and a changed form arms the reload prompt', async () => {
  render(form(vi.fn()));
  expect(pendingLeaveQuestion()).toBeNull();
  await userEvent.type(screen.getByLabelText('Name'), 'a');
  const event = new Event('beforeunload', { cancelable: true });
  window.dispatchEvent(event);
  expect(event.defaultPrevented).toBe(true);
});

// Combination R2-02 + steps: the fields that come back from a review step are new elements with the typed values.
test('typed input is still asked about after a step went to a review and back', async () => {
  const close = vi.fn();
  function Steps() {
    const [review, setReview] = useState(false);
    const [name, setName] = useState('');
    return (
      <ActionDialog
        title="Set Credentials"
        onEscape={review ? () => setReview(false) : close}
        escapeKeepsInput={review}
        action={{ label: review ? 'Save' : 'Continue', onPress: () => setReview(true) }}
      >
        {review ? <p>Review {name}</p> : <input aria-label="Name" value={name} onChange={(e) => setName(e.target.value)} />}
      </ActionDialog>
    );
  }
  render(<Steps />);
  await userEvent.type(screen.getByLabelText('Name'), 'abc');
  await userEvent.click(screen.getByRole('button', { name: 'Continue' }));
  await userEvent.keyboard('{Escape}');
  expect(screen.getByLabelText('Name')).toHaveValue('abc');
  await userEvent.keyboard('{Escape}');
  await screen.findByRole('alertdialog', { name: 'Discard Your Input?' });
  expect(close).not.toHaveBeenCalled();
});

// Combination R2-02 + create-then-open: a dialog whose action is running navigates away by itself (New Group, New Folder).
test('while its own action is pending, the dialog does not hold the page back', async () => {
  function Creating() {
    const [busy, setBusy] = useState(false);
    return <ActionDialog title="New Group" onEscape={vi.fn()} action={{ label: 'Create', onPress: () => setBusy(true), isPending: busy }}>
      <input aria-label="Name" />
    </ActionDialog>;
  }
  render(<Creating />);
  await userEvent.type(screen.getByLabelText('Name'), 'abc');
  expect(pendingLeaveQuestion()).not.toBeNull();
  await vi.waitFor(() => expect(screen.queryByRole('alertdialog')).toBeInTheDocument());
  await userEvent.click(screen.getByRole('button', { name: 'Keep Editing' }));
  await userEvent.click(screen.getByRole('button', { name: 'Create' }));
  expect(pendingLeaveQuestion()).toBeNull();
});

// Combination R2-02 + URL overlays: a dialog that closes by a route change must not ask a second time after Discard.
test('after Discard, the route change that closes the dialog is not asked again', async () => {
  const seen: Array<boolean | null> = [];
  const close = vi.fn(async () => {
    const q = pendingLeaveQuestion();
    seen.push(q === null ? null : await q);
  });
  render(form(close));
  await userEvent.type(screen.getByLabelText('Name'), 'abc');
  await userEvent.keyboard('{Escape}');
  await userEvent.click(await screen.findByRole('button', { name: 'Discard' }));
  await vi.waitFor(() => expect(close).toHaveBeenCalledTimes(1));
  await vi.waitFor(() => expect(seen).toHaveLength(1));
  expect(screen.queryByRole('alertdialog')).toBeNull();
  expect(seen[0] === null || seen[0] === true).toBe(true);
});
