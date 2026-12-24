/**
 * R2 focus class (R1-26..28, R2-13, R2-14, R2-20..22): after any layer, menu, undo or removal, focus goes to
 * the control that opened it (the control that stands for it when its element was replaced), else to the page.
 * One rule in kit/focus.ts; one test per way it was broken.
 */
import { act, fireEvent, render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { ConfigProvider, Input } from 'antd';
import { Modal } from '../components/Modal';
import { useRef, useState } from 'react';
import { expect, test } from 'vitest';
import RowListEditor from '../components/RowListEditor';
import { useFieldValidation } from '../validation';
import { ActionRow, BoxedGroup } from '../kit/BoxedList';
import { focusFirstInvalid, useFocusKeeper } from '../kit/focus';
import FormField from '../components/FormField';
import { Dialog } from '../kit/Dialog';
import { Banner } from '../kit/Shell';
import { ToastProvider } from '../kit/Toast';
import { useToast } from '../kit/toastContext';
import { installModalFocusReturn } from '../modalFocus';
import { renderWithQuery, TEST_ANTD } from '../test/render';

// A focus watch ends after 30 animation frames, not after a time: wait for frames, so load cannot cut the wait short.
const framesPass = (n: number) =>
  new Promise<void>((resolve) => {
    const tick = (left: number) => (left <= 0 ? resolve() : requestAnimationFrame(() => tick(left - 1)));
    tick(n);
  });

const page = (children: React.ReactNode) => (
  <>
    <main id="main-content" tabIndex={-1}>
      <h1 tabIndex={-1}>Page</h1>
    </main>
    {children}
  </>
);

test('R1-27: a toolbar that remounts while the dialog asks gets focus back on its new button', async () => {
  installModalFocusReturn();
  function Harness() {
    const [asking, setAsking] = useState(false);
    return (
      <>
        {!asking && (
          <div role="toolbar" aria-label="Selection actions">
            <button
              type="button"
              aria-label="Delete 2 selected objects"
              onClick={() => {
                setAsking(true);
                Modal.confirm({ title: 'Delete?', okText: 'Delete', cancelText: 'Cancel', onCancel: () => setAsking(false) });
              }}
            >
              Delete
            </button>
          </div>
        )}
      </>
    );
  }
  render(page(<Harness />));
  screen.getByRole('button', { name: 'Delete 2 selected objects' }).focus();
  fireEvent.click(screen.getByRole('button', { name: 'Delete 2 selected objects' }));
  fireEvent.click(await screen.findByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.getByRole('button', { name: 'Delete 2 selected objects' })).toHaveFocus());
});

test('R1-27: a dialog that opens after the toolbar already left (focus on the body) still returns to the new button', async () => {
  // The watchers of the tests before end within 0.5 s.
  await framesPass(35);
  function Harness() {
    const [phase, setPhase] = useState<'bar' | 'busy' | 'asking'>('bar');
    return (
      <>
        {phase === 'busy' || phase === 'asking' ? (
          <span role="status">Planning</span>
        ) : (
          <div role="toolbar" aria-label="Selection actions">
            <button type="button" onClick={() => { setPhase('busy'); setTimeout(() => setPhase('asking'), 50); }}>
              Delete…
            </button>
          </div>
        )}
        <Dialog isOpen={phase === 'asking'} title="Delete 2 Objects" actionLabel="Delete 2 Objects" destructive target={{ kind: 'Bucket', name: 'b' }} onCancel={() => setPhase('bar')} />
      </>
    );
  }
  render(<ConfigProvider {...TEST_ANTD}>{page(<Harness />)}</ConfigProvider>);
  screen.getByRole('button', { name: 'Delete…' }).focus();
  fireEvent.click(screen.getByRole('button', { name: 'Delete…' }));
  fireEvent.click(await screen.findByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.getByRole('button', { name: 'Delete…' })).toHaveFocus());
});

test('R2-13: an AntD modal opened from a menu item returns focus to the menu button, also with no hook of its own', async () => {
  installModalFocusReturn();
  // The focus watch of the test before (half a second) must have ended: it would move focus to the page heading.
  await framesPass(35);
  function Harness() {
    const [menu, setMenu] = useState(false);
    const [open, setOpen] = useState(false);
    return (
      <>
        <button type="button" onClick={() => setMenu(true)}>Row Menu</button>
        {menu && (
          <div role="menu">
            <button type="button" role="menuitem" onClick={() => { setMenu(false); setOpen(true); }}>Duplicate</button>
          </div>
        )}
        <Modal open={open} title="Duplicate user" onCancel={() => setOpen(false)} destroyOnHidden>
          <Input aria-label="Name of the copy" />
        </Modal>
      </>
    );
  }
  render(page(<ConfigProvider {...TEST_ANTD}><Harness /></ConfigProvider>));
  const trigger = screen.getByRole('button', { name: 'Row Menu' });
  trigger.focus();
  fireEvent.click(trigger);
  screen.getByRole('menuitem', { name: 'Duplicate' }).focus();
  fireEvent.click(screen.getByRole('menuitem', { name: 'Duplicate' }));
  // R2-14: the dialog starts on its first field, not on Close.
  await waitFor(() => expect(screen.getByRole('textbox', { name: 'Name of the copy' })).toHaveFocus());
  fireEvent.click(screen.getByRole('button', { name: 'Close' }));
  await waitFor(() => expect(document.querySelector('.ant-modal-wrap')).toBeNull());
  await waitFor(() => expect(trigger).toHaveFocus());
});

/** Rows with a trailing "Add" row and a note row that has no control. */
function Members({ initial }: { initial: string[] }) {
  const [items, setItems] = useState(initial);
  const toast = useToast();
  const root = useRef<HTMLDivElement>(null);
  useFocusKeeper(root);
  return (
    <div ref={root}>
      <div className="kit-box">
        {items.length === 0 && <div className="kit-row">Not in a group</div>}
        {items.map((g) => (
          <div key={g} className="kit-row">
            <span>{g}</span>
            <button
              type="button"
              aria-label={`Remove From ${g}`}
              onClick={() => {
                setItems((xs) => xs.filter((x) => x !== g));
                window.setTimeout(() => toast({ title: `Removed from ${g}`, action: { label: 'Undo', undo: true, onAction: () => window.setTimeout(() => setItems((xs) => [...xs, g]), 10) } }), 5);
              }}
            >
              x
            </button>
          </div>
        ))}
        <button type="button" className="kit-row">Add to Group…</button>
      </div>
      <label>
        Effective Access
        <select><option>a</option></select>
      </label>
    </div>
  );
}

test('R1-28: the last row removed hands focus to the Add row of its list, not to a select further down; Undo brings it back', async () => {
  const user = userEvent.setup();
  render(page(<ToastProvider><Members initial={['staff']} /></ToastProvider>));
  await user.click(screen.getByRole('button', { name: 'Remove From staff' }));
  await waitFor(() => expect(screen.getByRole('button', { name: 'Add to Group…' })).toHaveFocus());
  await user.click(await screen.findByRole('button', { name: 'Undo' }));
  await waitFor(() => expect(screen.getByRole('button', { name: 'Remove From staff' })).toHaveFocus());
});

test('R2-22: an Add row that adds fields moves focus to the first new field', async () => {
  function Harness() {
    const [rows, setRows] = useState<string[]>(['one']);
    return (
      <BoxedGroup title="Headers">
        {rows.map((r, i) => <input key={r} aria-label={`Header ${i + 1}`} />)}
        <ActionRow label="Add Header" adds onPress={() => setRows((x) => [...x, `n${x.length}`])} />
      </BoxedGroup>
    );
  }
  const user = userEvent.setup();
  render(page(<Harness />));
  await user.click(screen.getByRole('button', { name: 'Add Header' }));
  await waitFor(() => expect(screen.getByRole('textbox', { name: 'Header 2' })).toHaveFocus());
});

test('R2-14: RowListEditor opens a new row on its first field', async () => {
  function Harness() {
    const [items, setItems] = useState<{ id: string }[]>([]);
    return <RowListEditor items={items} onChange={setItems} newItem={() => ({ id: `r${items.length}` })} addLabel="Add destination" renderRow={(it) => <input aria-label={`Name ${it.id}`} />} />;
  }
  const user = userEvent.setup();
  render(page(<Harness />));
  await user.click(screen.getByRole('button', { name: /Add destination/ }));
  await waitFor(() => expect(screen.getByRole('textbox', { name: 'Name r0' })).toHaveFocus());
});

test('R2-21: a submit that finds errors puts focus on the first invalid field', async () => {
  function Harness() {
    const form = useFieldValidation();
    const name = form.text('name', '', () => {}, (t) => (t ? null : 'Enter a name.'));
    return (
      <form onSubmit={(e) => { e.preventDefault(); form.submit(); }}>
        <Input aria-label="Name" {...name.inputProps} aria-invalid={name.error ? true : undefined} />
        <button type="submit">Save</button>
      </form>
    );
  }
  const user = userEvent.setup();
  render(page(<Harness />));
  await user.click(screen.getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(screen.getByRole('textbox', { name: 'Name' })).toHaveFocus());
});

test('R2-20: dismissing a banner puts focus on the page title', async () => {
  function Harness() {
    const [on, setOn] = useState(true);
    return <>{on && <Banner onDismiss={() => setOn(false)}>The disk is filling up.</Banner>}</>;
  }
  const user = userEvent.setup();
  render(page(<Harness />));
  await user.click(screen.getByRole('button', { name: 'Dismiss' }));
  await waitFor(() => expect(screen.getByRole('heading', { name: 'Page' })).toHaveFocus());
});

test('the settle helper lets a test wait for a frame', async () => {
  await act(async () => { await new Promise((r) => setTimeout(r, 0)); });
});

// R2-21 (R3): the press on Create that blurs the empty name must not show the error first: the error line pushes the button away and the press is lost.
test('R2-21: a press on a button blurs an empty field with no error shown; the press itself shows it and focuses the field', async () => {
  function Harness() {
    const form = useFieldValidation();
    const name = form.text('name', '', () => {}, (t) => (t ? null : 'Enter a name.'));
    return (
      <form onSubmit={(e) => { e.preventDefault(); form.submit(); }}>
        <Input aria-label="Name" {...name.inputProps} aria-invalid={name.error ? true : undefined} />
        {name.error && <p>{name.error}</p>}
        <button type="submit">Create user</button>
      </form>
    );
  }
  render(page(<Harness />));
  const field = screen.getByRole('textbox', { name: 'Name' });
  const button = screen.getByRole('button', { name: 'Create user' });
  field.focus();
  fireEvent.pointerDown(button);
  field.blur();
  expect(screen.queryByText('Enter a name.')).toBeNull();
  fireEvent.click(button);
  expect(await screen.findByText('Enter a name.')).toBeInTheDocument();
  await waitFor(() => expect(field).toHaveFocus());
});

test('R2-21: leaving an empty field for another field still shows its error', async () => {
  function Harness() {
    const form = useFieldValidation();
    const name = form.text('name', '', () => {}, (t) => (t ? null : 'Enter a name.'));
    return (
      <>
        <Input aria-label="Name" {...name.inputProps} />
        {name.error && <p>{name.error}</p>}
        <Input aria-label="Other" />
      </>
    );
  }
  render(<Harness />);
  await userEvent.click(screen.getByRole('textbox', { name: 'Name' }));
  await userEvent.click(screen.getByRole('textbox', { name: 'Other' }));
  expect(await screen.findByText('Enter a name.')).toBeInTheDocument();
});

// R2-21: a composite field (a wrapper div around inputs) marks the wrapper invalid; focus goes to the first control inside it, not to a div that cannot take it.
test('R2-21: a submit that finds an error on a composite field focuses its first control', async () => {
  function Harness() {
    const [tried, setTried] = useState(false);
    return (
      <>
        <FormField label="Source" error={tried ? 'Choose the bucket to copy from.' : undefined}>
          <div>
            <input aria-label="Bucket" />
            <input aria-label="Prefix" />
          </div>
        </FormField>
        <button type="button" onClick={() => { setTried(true); focusFirstInvalid(); }}>Review</button>
      </>
    );
  }
  const user = userEvent.setup();
  renderWithQuery(page(<Harness />));
  await user.click(screen.getByRole('button', { name: 'Review' }));
  await waitFor(() => expect(screen.getByRole('textbox', { name: 'Bucket' })).toHaveFocus());
});
