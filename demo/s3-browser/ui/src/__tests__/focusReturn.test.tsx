/**
 * R1-26..28: focus never ends on <body> after a layer closes. One rule (kit/focus.ts): the opener, or the page's
 * stable target when the opener is gone. One test per primitive.
 */
import { fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { Modal } from '../components/Modal';
import { useState } from 'react';
import { expect, test } from 'vitest';
import KeyboardDropdown from '../components/KeyboardDropdown';
import { useFocusRegion } from '../hooks/useRestoreFocus';
import { Dialog } from '../kit/Dialog';
import { MenuButton } from '../kit/Menu';
import { ToastProvider } from '../kit/Toast';
import { useToast } from '../kit/toastContext';
import { UtilityPane } from '../kit/UtilityPane';
import { installModalFocusReturn } from '../modalFocus';

const page = (children: React.ReactNode) => (
  <>
    <main id="main-content" tabIndex={-1}>
      <h1 tabIndex={-1}>Page</h1>
    </main>
    {children}
  </>
);

/** The row button that opened a layer is removed by the answer (a delete). */
function DeleteRow({ gone }: { gone: boolean }) {
  const [rows, setRows] = useState(['a', 'b']);
  const [asking, setAsking] = useState(false);
  return (
    <>
      {rows.map((r) => (
        <button key={r} type="button" onClick={() => setAsking(true)}>{`Row ${r}`}</button>
      ))}
      <Dialog
        isOpen={asking}
        title="Delete Row?"
        actionLabel="Delete Row"
        destructive
        target={{ kind: 'Row', name: 'a' }}
        onCancel={() => setAsking(false)}
        onAction={() => {
          setAsking(false);
          if (gone) setRows((xs) => xs.slice(1));
        }}
      />
    </>
  );
}

test('Dialog: Cancel returns focus to the control that opened it, also when a menu closed first', async () => {
  const user = userEvent.setup();
  function Harness() {
    const [open, setOpen] = useState(false);
    return (
      <>
        <button type="button" onClick={() => { (document.activeElement as HTMLElement).blur(); window.setTimeout(() => setOpen(true), 5); }}>Opener</button>
        <Dialog isOpen={open} title="Sure?" actionLabel="Do It" onCancel={() => setOpen(false)} />
      </>
    );
  }
  render(page(<Harness />));
  await user.click(screen.getByRole('button', { name: 'Opener' }));
  await user.click(await screen.findByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.getByRole('button', { name: 'Opener' })).toHaveFocus());
});

test('Dialog: when the opener is gone after the answer, focus goes to the page, never to <body>', async () => {
  const user = userEvent.setup();
  render(page(<DeleteRow gone />));
  await user.click(screen.getByRole('button', { name: 'Row a' }));
  await user.click(await screen.findByRole('button', { name: 'Delete Row' }));
  await waitFor(() => expect(screen.queryByRole('button', { name: 'Row a' })).toBeNull());
  await waitFor(() => expect(document.activeElement).not.toBe(document.body));
});

test('Menu: an item that opens a dialog gives focus back to the menu button on Cancel', async () => {
  const user = userEvent.setup();
  function Harness() {
    const [open, setOpen] = useState(false);
    return (
      <>
        <MenuButton label="Row Menu" icon="more" sections={[[{ id: 'del', label: 'Delete…', onAction: () => window.setTimeout(() => setOpen(true), 20) }]]} />
        <Dialog isOpen={open} title="Delete?" actionLabel="Delete" onCancel={() => setOpen(false)} />
      </>
    );
  }
  render(page(<Harness />));
  await user.click(screen.getByRole('button', { name: 'Row Menu' }));
  await user.click(await screen.findByRole('menuitem', { name: 'Delete…' }));
  await user.click(await screen.findByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.getByRole('button', { name: 'Row Menu' })).toHaveFocus());
});

test('UtilityPane: closing a pane that a menu item opened returns focus to the menu button', async () => {
  const user = userEvent.setup();
  function Harness() {
    const [open, setOpen] = useState(false);
    return (
      <>
        <MenuButton label="Row Menu" icon="more" sections={[[{ id: 'details', label: 'Show Details', onAction: () => setOpen(true) }]]} />
        {open && (
          <UtilityPane title="Details" mode="overlay" closeLabel="Close Details" onClose={() => setOpen(false)}>
            <p>Body</p>
          </UtilityPane>
        )}
      </>
    );
  }
  render(page(<Harness />));
  await user.click(screen.getByRole('button', { name: 'Row Menu' }));
  await user.click(await screen.findByRole('menuitem', { name: 'Show Details' }));
  await screen.findByRole('heading', { name: 'Details' });
  await user.click(screen.getByRole('button', { name: 'Close Details' }));
  await waitFor(() => expect(screen.getByRole('button', { name: 'Row Menu' })).toHaveFocus());
});

function UndoHarness({ removeOpener }: { removeOpener: boolean }) {
  const toast = useToast();
  const [shown, setShown] = useState(true);
  return (
    <>
      {shown && (
        <button
          type="button"
          onClick={() => {
            toast({ title: 'Deleted', action: { label: 'Undo', onAction: () => {} } });
            if (removeOpener) setShown(false);
          }}
        >
          Delete Row
        </button>
      )}
    </>
  );
}

test('Toast: Undo returns focus to the opener', async () => {
  const user = userEvent.setup();
  render(page(<ToastProvider><UndoHarness removeOpener={false} /></ToastProvider>));
  await user.click(screen.getByRole('button', { name: 'Delete Row' }));
  await user.click(await screen.findByRole('button', { name: 'Undo' }));
  await waitFor(() => expect(screen.getByRole('button', { name: 'Delete Row' })).toHaveFocus());
});

test('Toast: Undo with the opener gone puts focus on the page, never on <body>', async () => {
  const user = userEvent.setup();
  render(page(<ToastProvider><UndoHarness removeOpener /></ToastProvider>));
  await user.click(screen.getByRole('button', { name: 'Delete Row' }));
  await user.click(await screen.findByRole('button', { name: 'Undo' }));
  await waitFor(() => expect(screen.getByRole('heading', { name: 'Page' })).toHaveFocus());
});

test('KeyboardDropdown: Escape returns focus to the trigger, and an item that opens a modal hands the modal the trigger', async () => {
  installModalFocusReturn();
  const user = userEvent.setup();
  render(
    page(
      <KeyboardDropdown menu={{ items: [{ key: 'del', label: 'Delete' }], onClick: () => Modal.confirm({ title: 'Delete it?', okText: 'Delete', cancelText: 'Cancel' }) }}>
        <button type="button">Actions</button>
      </KeyboardDropdown>,
    ),
  );
  await user.click(screen.getByRole('button', { name: 'Actions' }));
  await screen.findByRole('menuitem', { name: 'Delete' });
  await user.keyboard('{Escape}');
  await waitFor(() => expect(screen.getByRole('button', { name: 'Actions' })).toHaveFocus());
  await user.click(screen.getByRole('button', { name: 'Actions' }));
  await user.click(await screen.findByRole('menuitem', { name: 'Delete' }));
  await user.click(await screen.findByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.getByRole('button', { name: 'Actions' })).toHaveFocus());
});

test('Modal.confirm from a control that is gone later ends on the page, never on <body>', async () => {
  installModalFocusReturn();
  function Harness() {
    const [shown, setShown] = useState(true);
    return shown ? (
      <button type="button" onClick={() => { Modal.confirm({ title: 'Sure?', okText: 'Go', cancelText: 'Cancel' }); setShown(false); }}>Start</button>
    ) : null;
  }
  render(page(<Harness />));
  fireEvent.click(screen.getByRole('button', { name: 'Start' }));
  fireEvent.click(await screen.findByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(document.activeElement).not.toBe(document.body));
});

function FocusRegionHarness() {
  const [open, setOpen] = useState(false);
  const region = useFocusRegion(open);
  return (
    <>
      <button type="button" disabled={open} onClick={() => setOpen(true)}>New Thing</button>
      {open && (
        <div ref={region}>
          <input aria-label="Name" />
          <button type="button" onClick={() => setOpen(false)}>Close Editor</button>
        </div>
      )}
    </>
  );
}

test('useFocusRegion: an editor that replaces its button takes focus, and gives it back on close', async () => {
  const user = userEvent.setup();
  render(page(<FocusRegionHarness />));
  await user.click(screen.getByRole('button', { name: 'New Thing' }));
  await waitFor(() => expect(screen.getByRole('textbox', { name: 'Name' })).toHaveFocus());
  await user.click(screen.getByRole('button', { name: 'Close Editor' }));
  await waitFor(() => expect(screen.getByRole('button', { name: 'New Thing' })).toHaveFocus());
});


// R3-25: the discard question of a classic dialog gives focus back to the button that opened the dialog.
test('Cancel, then Discard, on a classic dialog returns focus to its opener', async () => {
  const restore = installModalFocusReturn();
  const { GuardedCancel, GuardedModal } = await import('../components/GuardedModal');
  function Host() {
    const [open, setOpen] = useState(false);
    return page(
      <>
        <button type="button" onClick={() => setOpen(true)}>Duplicate</button>
        {open && (
          <GuardedModal open title="Duplicate user" onCancel={() => setOpen(false)} footer={<GuardedCancel />}>
            <input aria-label="Name" />
          </GuardedModal>
        )}
      </>,
    );
  }
  render(<Host />);
  const opener = screen.getByRole('button', { name: 'Duplicate' });
  await userEvent.click(opener);
  await userEvent.type(await screen.findByLabelText('Name'), 'abc');
  await userEvent.click(screen.getByRole('button', { name: 'Cancel' }));
  await userEvent.click(await screen.findByRole('button', { name: 'Discard' }));
  await waitFor(() => expect(screen.queryByLabelText('Name')).toBeNull());
  await waitFor(() => expect(opener).toHaveFocus());
  restore();
});
