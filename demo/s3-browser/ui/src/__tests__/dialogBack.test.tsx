// R17-J: browser Back with a kit dialog open closes the dialog and stays on the page.
import { act, render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { beforeEach, describe, expect, test } from 'vitest';
import { ActionDialog } from '../kit/ActionDialog';
import { Dialog } from '../kit/Dialog';
import { useUrlRouter } from '../useUrlRouter';

const PAGE = '/_/admin/access/users?ui=next';
const PREV = '/_/admin/dashboard?ui=next';
const here = () => window.location.pathname + window.location.search;

function Harness() {
  useUrlRouter();
  const [confirm, setConfirm] = useState(false);
  const [form, setForm] = useState(false);
  return (
    <main>
      <button onClick={() => setConfirm(true)}>Open Confirm</button>
      <button onClick={() => setForm(true)}>Open Form</button>
      <Dialog isOpen={confirm} title="Delete Thing" destructive target={{ kind: 'Thing', name: 't' }} actionLabel="Delete" onAction={() => setConfirm(false)} onCancel={() => setConfirm(false)}>
        <p>Sure?</p>
      </Dialog>
      {form && (
        <ActionDialog title="New Thing" onEscape={() => setForm(false)} cancel={{ label: 'Cancel', onPress: () => setForm(false) }} action={{ label: 'Add', onPress: () => setForm(false) }}>
          <label>
            Name
            <input aria-label="Name" />
          </label>
        </ActionDialog>
      )}
    </main>
  );
}

const back = () => act(async () => { window.history.back(); await new Promise((r) => setTimeout(r, 40)); });

beforeEach(() => {
  window.history.replaceState(null, '', PREV);
  window.history.pushState(null, '', PAGE);
});

describe('Back with a dialog open', () => {
  test('closes a confirm dialog and stays on the page', async () => {
    render(<Harness />);
    await userEvent.click(screen.getByRole('button', { name: 'Open Confirm' }));
    expect(screen.getByRole('alertdialog')).toBeInTheDocument();
    await back();
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    expect(here()).toBe(PAGE);
  });

  test('a form dialog with typed input asks first; Keep Editing stays, Discard closes; the page stays', async () => {
    const user = userEvent.setup();
    render(<Harness />);
    await user.click(screen.getByRole('button', { name: 'Open Form' }));
    await user.type(screen.getByRole('textbox', { name: 'Name' }), 'abc');
    await back();
    expect(screen.getByRole('alertdialog', { name: 'Discard Your Input?' })).toBeInTheDocument();
    expect(here()).toBe(PAGE);
    await back();
    expect(screen.queryByRole('alertdialog')).not.toBeInTheDocument();
    expect(screen.getByRole('textbox', { name: 'Name' })).toHaveValue('abc');
    await back();
    await user.click(await screen.findByRole('button', { name: 'Discard' }));
    expect(screen.queryByRole('dialog', { name: 'New Thing' })).not.toBeInTheDocument();
    expect(here()).toBe(PAGE);
  });

  test('with no dialog open, Back leaves the page as before', async () => {
    render(<Harness />);
    await back();
    expect(here()).toBe(PREV);
  });
});
