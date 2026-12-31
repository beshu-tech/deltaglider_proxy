import { act, fireEvent, render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { afterEach, describe, expect, test, vi } from 'vitest';
import { Checkbox } from '../kit/Checkbox';
import { DataTable, type Column } from '../kit/DataTable';
import { Dialog } from '../kit/Dialog';
import type { TableSort } from '../kit/logic';
import { MenuButton } from '../kit/Menu';
import { PathBar } from '../kit/PathBar';
import { ViewSwitcher } from '../kit/Shell';
import { SidebarTree } from '../kit/SidebarTree';
import { ToastProvider } from '../kit/Toast';
import { failureToast } from '../next/errorText';
import { useToast } from '../kit/toastContext';

type Row = { name: string; size: number };
type Col = 'name' | 'size';
const ROWS: Row[] = [
  { name: 'a', size: 2 },
  { name: 'b', size: 1 },
];
const COLUMNS: Column<Row, Col>[] = [
  { id: 'name', label: 'Name', sortable: true, grow: true, render: (r) => r.name },
  { id: 'size', label: 'Size', sortable: true, align: 'end', render: (r) => String(r.size) },
];

function SortedTable() {
  const [sort, setSort] = useState<TableSort<Col>>({ column: 'name', order: 'ascend' });
  return <DataTable label="Files" columns={COLUMNS} rows={ROWS} rowKey={(r) => r.name} sort={sort} onSort={setSort} />;
}

afterEach(() => vi.useRealTimers());

describe('DataTable', () => {
  test('aria-sort is on the sorted column only and follows the sort cycle', async () => {
    const user = userEvent.setup();
    render(<SortedTable />);
    const header = (name: string) => screen.getByRole('columnheader', { name: new RegExp(name) });
    expect(header('Name')).toHaveAttribute('aria-sort', 'ascending');
    expect(header('Size')).not.toHaveAttribute('aria-sort');

    await user.click(within(header('Size')).getByRole('button'));
    expect(header('Size')).toHaveAttribute('aria-sort', 'ascending');
    expect(header('Name')).not.toHaveAttribute('aria-sort');

    // The keyboard sorts too: Enter on the focused header button reverses.
    within(header('Size')).getByRole('button').focus();
    await user.keyboard('{Enter}');
    expect(header('Size')).toHaveAttribute('aria-sort', 'descending');
  });

  test('the table carries its label', () => {
    render(<SortedTable />);
    expect(screen.getByRole('table', { name: 'Files' })).toBeInTheDocument();
  });
});

describe('Checkbox', () => {
  test('Space toggles it; indeterminate reads as mixed', async () => {
    const user = userEvent.setup();
    const onChange = vi.fn();
    const { rerender } = render(<Checkbox aria-label="Select All" isSelected={false} onChange={onChange} />);
    const box = screen.getByRole('checkbox', { name: 'Select All' });
    box.focus();
    await user.keyboard(' ');
    expect(onChange).toHaveBeenCalledWith(true);

    rerender(<Checkbox aria-label="Select All" isSelected={false} isIndeterminate onChange={onChange} />);
    expect(screen.getByRole('checkbox', { name: 'Select All' })).toBePartiallyChecked();
  });
});

describe('MenuButton', () => {
  test('opens from the keyboard, moves with arrows, runs an item, and Esc returns focus', async () => {
    const user = userEvent.setup();
    const refresh = vi.fn();
    const toggle = vi.fn();
    render(
      <MenuButton
        label="Folder Menu"
        icon="more"
        sections={[
          [
            { id: 'refresh', label: 'Refresh', onAction: refresh },
            { id: 'copy', label: 'Copy Path', onAction: () => {} },
          ],
          [{ id: 'hidden', label: 'Show System Files', checked: true, onAction: toggle }],
        ]}
      />,
    );
    const trigger = screen.getByRole('button', { name: 'Folder Menu' });
    expect(trigger).toHaveAttribute('aria-haspopup');
    trigger.focus();
    await user.keyboard('{Enter}');
    const menu = await screen.findByRole('menu', { name: 'Folder Menu' });
    expect(within(menu).getByRole('menuitemcheckbox', { name: 'Show System Files' })).toHaveAttribute('aria-checked', 'true');
    await waitFor(() => expect(within(menu).getByRole('menuitem', { name: 'Refresh' })).toHaveFocus());
    await user.keyboard('{ArrowDown}');
    expect(within(menu).getByRole('menuitem', { name: 'Copy Path' })).toHaveFocus();

    await user.keyboard('{Escape}');
    expect(screen.queryByRole('menu')).not.toBeInTheDocument();
    await waitFor(() => expect(trigger).toHaveFocus());

    await user.click(trigger);
    await user.click(await screen.findByRole('menuitem', { name: 'Refresh' }));
    expect(refresh).toHaveBeenCalledTimes(1);

    await user.click(trigger);
    await user.click(await screen.findByRole('menuitemcheckbox', { name: 'Show System Files' }));
    expect(toggle).toHaveBeenCalledTimes(1);
  });
});

describe('Dialog', () => {
  test('destructive: Cancel comes first and has focus; Enter and Esc do not delete', async () => {
    const user = userEvent.setup();
    const onAction = vi.fn();
    const onCancel = vi.fn();
    render(
      <Dialog isOpen title="Delete 2 Objects?" actionLabel="Delete 2 Objects" destructive target={{ kind: 'Folder', name: 'releases/2026/' }} onAction={onAction} onCancel={onCancel}>
        <p>This cannot be undone</p>
      </Dialog>,
    );
    const dialog = screen.getByRole('alertdialog', { name: 'Delete 2 Objects?' });
    const buttons = within(dialog).getAllByRole('button');
    expect(buttons.map((b) => b.textContent)).toEqual(['Cancel', 'Delete 2 Objects']);
    expect(buttons[0]).toHaveFocus();

    await user.keyboard('{Enter}');
    expect(onAction).not.toHaveBeenCalled();
    await user.keyboard('{Escape}');
    expect(onCancel).toHaveBeenCalled();

    await user.click(within(dialog).getByRole('button', { name: 'Delete 2 Objects' }));
    expect(onAction).toHaveBeenCalledTimes(1);
  });

  test('without an action it is a message with one Close button', async () => {
    const user = userEvent.setup();
    const onCancel = vi.fn();
    render(<Dialog isOpen title="About" onCancel={onCancel}>Version 1</Dialog>);
    const dialog = screen.getByRole('dialog', { name: 'About' });
    expect(within(dialog).getAllByRole('button').map((b) => b.textContent)).toEqual(['Close']);
    await user.click(within(dialog).getByRole('button', { name: 'Close' }));
    expect(onCancel).toHaveBeenCalled();
  });
});

function ToastButton({ action }: { action?: () => void }) {
  const toast = useToast();
  return <button onClick={() => toast({ title: 'Path copied', action: action ? { label: 'Retry', onAction: action } : undefined })}>show</button>;
}

describe('Toast', () => {
  test('shows in the status region and goes after its timeout; hover pauses it', () => {
    vi.useFakeTimers();
    render(
      <ToastProvider>
        <ToastButton />
      </ToastProvider>,
    );
    const region = screen.getByRole('status');
    fireEvent.click(screen.getByText('show'));
    expect(region).toHaveTextContent('Path copied');

    fireEvent.mouseEnter(region.querySelector('.kit-toast')!);
    act(() => vi.advanceTimersByTime(20_000));
    expect(region).toHaveTextContent('Path copied');

    fireEvent.mouseLeave(region.querySelector('.kit-toast')!);
    act(() => vi.advanceTimersByTime(4_999));
    expect(region).toHaveTextContent('Path copied');
    act(() => vi.advanceTimersByTime(1));
    expect(region).not.toHaveTextContent('Path copied');
  });

  test('a failure toast (stay) is still there after any wait and goes only when closed (R50-6)', () => {
    vi.useFakeTimers();
    function Failed() {
      const toast = useToast();
      return <button onClick={() => toast(failureToast('Another admin changed the user dana, so nothing was saved. Press again'))}>show</button>;
    }
    render(
      <ToastProvider>
        <Failed />
      </ToastProvider>,
    );
    fireEvent.click(screen.getByText('show'));
    act(() => vi.advanceTimersByTime(10 * 60_000));
    expect(screen.getByRole('alert')).toHaveTextContent('Another admin changed the user dana');
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(screen.queryByRole('alert')).toBeNull();
    expect(screen.getByRole('status')).not.toHaveTextContent('Another admin changed the user dana');
    vi.useRealTimers();
  });

  test('a toast with a deadline goes at it, also while hover pauses it', () => {
    vi.useFakeTimers();
    function Deadline() {
      const toast = useToast();
      return <button onClick={() => toast({ title: '1 object deleted', action: { label: 'Undo', onAction: () => {}, undo: true }, until: Date.now() + 3_000 })}>show</button>;
    }
    render(
      <ToastProvider>
        <Deadline />
      </ToastProvider>,
    );
    const region = screen.getByRole('status');
    fireEvent.click(screen.getByText('show'));
    fireEvent.mouseEnter(region.querySelector('.kit-toast')!);
    act(() => vi.advanceTimersByTime(2_999));
    expect(region).toHaveTextContent('1 object deleted');
    act(() => vi.advanceTimersByTime(1));
    expect(region).not.toHaveTextContent('1 object deleted');
    vi.useRealTimers();
  });

  test('a deadline toast stays while focus is inside it, shows the seconds left and the shortcut', () => {
    vi.useFakeTimers();
    function Deadline() {
      const toast = useToast();
      return (
        <button onClick={() => toast({ title: '1 object deleted', action: { label: 'Undo', onAction: () => {}, undo: true, hint: 'Ctrl+Z' }, until: Date.now() + 3_000 })}>
          show
        </button>
      );
    }
    render(
      <ToastProvider>
        <Deadline />
      </ToastProvider>,
    );
    const region = screen.getByRole('status');
    fireEvent.click(screen.getByText('show'));
    expect(region).toHaveTextContent('3 s');
    expect(region).toHaveTextContent('Ctrl+Z');
    act(() => vi.advanceTimersByTime(1_000));
    expect(region).toHaveTextContent('2 s');
    act(() => screen.getByRole('button', { name: 'Undo' }).focus());
    act(() => vi.advanceTimersByTime(5_000));
    expect(region).toHaveTextContent('1 object deleted');
    expect(region).not.toHaveTextContent(/\d s/);
    act(() => screen.getByRole('button', { name: 'Undo' }).blur());
    act(() => vi.advanceTimersByTime(0));
    expect(region).not.toHaveTextContent('1 object deleted');
    vi.useRealTimers();
  });

  test('a toast with room to hold (holdUntil) stays under the pointer past its end, and counts to the hold end', () => {
    vi.useFakeTimers();
    function Hold() {
      const toast = useToast();
      const now = Date.now();
      return <button onClick={() => toast({ title: '1 object deleted', action: { label: 'Undo', onAction: () => {}, undo: true }, until: now + 3_000, holdUntil: now + 9_000 })}>show</button>;
    }
    render(
      <ToastProvider>
        <Hold />
      </ToastProvider>,
    );
    const region = screen.getByRole('status');
    fireEvent.click(screen.getByText('show'));
    expect(region).toHaveTextContent('3 s');
    fireEvent.mouseEnter(region.querySelector('.kit-toast')!);
    act(() => vi.advanceTimersByTime(5_000));
    expect(region).toHaveTextContent('1 object deleted');
    expect(region).toHaveTextContent('4 s');
    fireEvent.mouseLeave(region.querySelector('.kit-toast')!);
    act(() => vi.advanceTimersByTime(0));
    expect(region).not.toHaveTextContent('1 object deleted');
    vi.useRealTimers();
  });

  test('the Undo of a toast that left before its deadline stays on Ctrl+Z to the deadline, and runs once (R41-3)', () => {
    vi.useFakeTimers();
    const run = vi.fn();
    function Gone() {
      const toast = useToast();
      const now = Date.now();
      return <button onClick={() => toast({ title: '1 object deleted', action: { label: 'Undo', onAction: run, undo: true }, until: now + 30_000, holdUntil: now + 30_000 })}>show</button>;
    }
    render(
      <ToastProvider>
        <Gone />
      </ToastProvider>,
    );
    const region = screen.getByRole('status');
    fireEvent.click(screen.getByText('show'));
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    expect(region).not.toHaveTextContent('1 object deleted');
    fireEvent.keyDown(document.body, { key: 'z', ctrlKey: true });
    expect(run).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(document.body, { key: 'z', ctrlKey: true });
    expect(run).toHaveBeenCalledTimes(1);
    fireEvent.click(screen.getByText('show'));
    fireEvent.click(screen.getByRole('button', { name: 'Close' }));
    act(() => vi.advanceTimersByTime(31_000));
    fireEvent.keyDown(document.body, { key: 'z', ctrlKey: true });
    expect(run).toHaveBeenCalledTimes(1);
    vi.useRealTimers();
  });

  test('the Undo button of a live toast is not kept for Ctrl+Z after it ran (R41-3)', () => {
    vi.useFakeTimers();
    const run = vi.fn();
    function Once() {
      const toast = useToast();
      const now = Date.now();
      return <button onClick={() => toast({ title: '1 object deleted', action: { label: 'Undo', onAction: run, undo: true }, until: now + 30_000, holdUntil: now + 30_000 })}>show</button>;
    }
    render(
      <ToastProvider>
        <Once />
      </ToastProvider>,
    );
    fireEvent.click(screen.getByText('show'));
    fireEvent.click(screen.getByRole('button', { name: 'Undo' }));
    fireEvent.keyDown(document.body, { key: 'z', ctrlKey: true });
    expect(run).toHaveBeenCalledTimes(1);
    vi.useRealTimers();
  });

  test('a touch screen (coarse primary pointer) shows no keyboard hint; the Undo button stays', () => {
    const real = window.matchMedia;
    window.matchMedia = ((q: string) => ({ matches: q === '(pointer: coarse)', media: q, addEventListener: () => {}, removeEventListener: () => {} })) as unknown as typeof window.matchMedia;
    function Touch() {
      const toast = useToast();
      return <button onClick={() => toast({ title: '1 object deleted', action: { label: 'Undo', onAction: () => {}, undo: true, hint: 'Ctrl+Z' } })}>show</button>;
    }
    render(
      <ToastProvider>
        <Touch />
      </ToastProvider>,
    );
    fireEvent.click(screen.getByText('show'));
    const region = screen.getByRole('status');
    expect(region).toHaveTextContent('1 object deleted');
    expect(screen.getByRole('button', { name: 'Undo' })).toBeInTheDocument();
    expect(region).not.toHaveTextContent('Ctrl+Z');
    window.matchMedia = real;
  });

  test('a toast that another replaced resumes when that one leaves, before its deadline only', () => {
    vi.useFakeTimers();
    const resume = vi.fn();
    function Two() {
      const toast = useToast();
      return (
        <>
          <button onClick={() => toast({ title: 'deleting', action: { label: 'Undo', onAction: () => {} }, until: Date.now() + 8_000, resume })}>first</button>
          <button onClick={() => toast({ title: 'link copied' })}>second</button>
        </>
      );
    }
    render(
      <ToastProvider>
        <Two />
      </ToastProvider>,
    );
    const region = screen.getByRole('status');
    fireEvent.click(screen.getByText('first'));
    fireEvent.click(screen.getByText('second'));
    expect(region).toHaveTextContent('link copied');
    expect(resume).not.toHaveBeenCalled();
    act(() => vi.advanceTimersByTime(5_000));
    expect(region).not.toHaveTextContent('link copied');
    expect(resume).toHaveBeenCalledTimes(1);
    // The replacing toast leaves after the deadline: the replaced one does not come back.
    fireEvent.click(screen.getByText('first'));
    act(() => vi.advanceTimersByTime(4_000));
    fireEvent.click(screen.getByText('second'));
    act(() => vi.advanceTimersByTime(5_000));
    expect(region).not.toHaveTextContent('link copied');
    expect(resume).toHaveBeenCalledTimes(1);
    vi.useRealTimers();
  });

  test('the action button runs and closes the toast', async () => {
    const user = userEvent.setup();
    const retry = vi.fn();
    render(
      <ToastProvider>
        <ToastButton action={retry} />
      </ToastProvider>,
    );
    await user.click(screen.getByText('show'));
    await user.click(screen.getByRole('button', { name: 'Retry' }));
    expect(retry).toHaveBeenCalledTimes(1);
    expect(screen.getByRole('status')).not.toHaveTextContent('Path copied');
  });
});

describe('navigation', () => {
  test('PathBar collapses the middle into a menu; the last crumb is the current page', () => {
    const crumbs = ['bucket', 'a', 'b', 'c', 'd', 'e'].map((label) => ({ label, href: `/x/${label}` }));
    render(<PathBar crumbs={crumbs} max={4} />);
    const nav = screen.getByRole('navigation', { name: 'Location' });
    expect(within(nav).getAllByRole('link').map((l) => l.textContent)).toEqual(['bucket', 'd', 'e']);
    expect(within(nav).getByRole('link', { name: 'e' })).toHaveAttribute('aria-current', 'page');
    expect(within(nav).getByRole('button', { name: 'Show 3 Hidden Folders' })).toBeInTheDocument();
  });

  test('PathBar with keepEnd 1 (a phone) shows the first crumb, the menu and the current page only', () => {
    const crumbs = ['bucket', 'a', 'b', 'c'].map((label) => ({ label, href: `/x/${label}` }));
    render(<PathBar crumbs={crumbs} max={2} keepEnd={1} />);
    const nav = screen.getByRole('navigation', { name: 'Location' });
    expect(within(nav).getAllByRole('link').map((l) => l.textContent)).toEqual(['bucket', 'c']);
    expect(within(nav).getByRole('button', { name: 'Show 2 Hidden Folders' })).toBeInTheDocument();
  });

  test('ViewSwitcher marks the current view; SidebarTree marks the current row', () => {
    render(
      <>
        <ViewSwitcher
          current="objects"
          views={[
            { id: 'objects', label: 'Objects', icon: 'objects', href: '/o' },
            { id: 'settings', label: 'Settings', icon: 'settings', href: '/s' },
          ]}
        />
        <SidebarTree label="Buckets" current="b2" groups={[{ parent: 'disk', rows: [{ id: 'b1', label: 'b1', href: '/b1' }, { id: 'b2', label: 'b2', href: '/b2' }] }]} />
      </>,
    );
    expect(screen.getByRole('link', { name: 'Objects' })).toHaveAttribute('aria-current', 'page');
    expect(screen.getByRole('link', { name: 'Settings' })).not.toHaveAttribute('aria-current');
    const tree = screen.getByRole('navigation', { name: 'Buckets' });
    expect(within(tree).getByRole('link', { name: /b2/ })).toHaveAttribute('aria-current', 'page');
    expect(within(tree).getByRole('list', { name: 'disk' })).toBeInTheDocument();
  });
});
