// R24-1: no confirm stays open (or busy) over the storage tick dialog; the ticks are the only open question, and the dialog sits over every other one.
import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, test, vi } from 'vitest';
import { StorageConfirmHost } from '../components/StorageConfirmHost';
import RowActionsMenu from '../components/RowActionsMenu';
import { confirmDelete } from '../components/confirmDelete';
import { confirmDialog } from '../confirmDialog';
import { Modal } from '../components/Modal';
import { withStorageConfirm } from '../confirmBroker';
import { Z } from '../theme';
import type { StorageChange } from '../storageChange';
import { renderWithQuery } from '../test/render';

const ROW: StorageChange = { class: 'backend', subject: "backend 'aws-dr'", token: 'backend:aws-dr', covers: [], before: 'filesystem /d', after: 'is removed', confirmed: false };
const REFUSED = { applied: false, error: 'refused', storage_changes: [ROW], storage_confirm_all: 'all@d1' };
const write = () => withStorageConfirm(async (c) => (c?.storageAll === 'all@d1' ? { applied: true } : REFUSED));

afterEach(() => {
  Modal.destroyAll();
});

const TITLE = 'Stored Objects Not Served';
const dialogTitles = () => screen.queryAllByRole('dialog').map((d) => d.getAttribute('aria-label') ?? d.querySelector('.ant-modal-title, .ant-modal-confirm-title')?.textContent ?? '');

/** Every static confirm of the classic UI that can wait on a write: opened as the app opens it, the OK press starts the write. */
const CONFIRMS: Array<[string, () => Promise<unknown>]> = [
  ['Modal.confirm with an async onOk (bucket card, section editor, job drawer)', () => new Promise((resolve) => {
    Modal.confirm({ title: 'Move the bucket?', okText: 'Move', onOk: () => write().then(resolve) });
  })],
  ['confirmDelete (objects)', () => new Promise((resolve) => confirmDelete('Delete it?', () => write().then(resolve)))],
  ['confirmDialog, then the write', async () => {
    if (await confirmDialog({ title: 'Remove it?', okText: 'Remove' })) await write();
  }],
];

describe('a static confirm that waits on a write', () => {
  test.each(CONFIRMS)('%s: the confirm is gone when the tick dialog opens', async (_name, open) => {
    renderWithQuery(<StorageConfirmHost />);
    const user = userEvent.setup();
    const done = open();
    const ok = await screen.findByRole('button', { name: /^(Move|Delete|Remove)$/ });
    await user.click(ok);
    await screen.findByText(TITLE);
    await vi.waitFor(() => expect(dialogTitles().filter((t) => t !== TITLE)).toEqual([]));
    const tick = screen.getByRole('dialog');
    await user.click(within(tick).getByRole('checkbox'));
    await user.click(within(tick).getByRole('button', { name: 'Apply' }));
    await done;
  });

  test('the row actions menu: Remove asks, and the tick dialog is the only dialog left', async () => {
    renderWithQuery(
      <>
        <StorageConfirmHost />
        <RowActionsMenu label="More actions" actions={[{ key: 'rm', label: 'Remove backend…', danger: true, confirm: { title: 'Remove backend "x"?', okText: 'Remove backend' }, onSelect: write }]} />
      </>,
    );
    const user = userEvent.setup();
    await user.click(screen.getByRole('button', { name: 'More actions' }));
    await user.click(await screen.findByText('Remove backend…'));
    await user.click(await screen.findByRole('button', { name: 'Remove backend' }));
    await screen.findByText(TITLE);
    await vi.waitFor(() => expect(dialogTitles()).toEqual([TITLE]));
  });
});

test('the tick dialog sits over a dialog of the page that is still open and busy', async () => {
  renderWithQuery(
    <>
      <Modal open title="Review changes" confirmLoading>
        <p>waiting</p>
      </Modal>
      <StorageConfirmHost />
    </>,
  );
  void write();
  await screen.findByText(TITLE);
  const wraps = [...document.querySelectorAll<HTMLElement>('.ant-modal-wrap')];
  const z = (title: string) => Number(wraps.find((w) => w.textContent?.includes(title))?.style.zIndex);
  expect(z(TITLE)).toBe(Z.storageAsk);
  expect(z(TITLE)).toBeGreaterThan(z('Review changes'));
});

test('the tick dialog closes only the confirm that waits on the write: an unrelated open question stays', async () => {
  renderWithQuery(<StorageConfirmHost />);
  const user = userEvent.setup();
  Modal.confirm({ title: 'Discard your input?', okText: 'Discard' });
  const done = new Promise((resolve) => Modal.confirm({ title: 'Move the bucket?', okText: 'Move', onOk: () => write().then(resolve) }));
  await user.click(await screen.findByRole('button', { name: 'Move' }));
  await screen.findByText(TITLE);
  await vi.waitFor(() => expect(dialogTitles().sort()).toEqual(['Discard your input?', TITLE].sort()));
  const tick = screen.getByText(TITLE).closest<HTMLElement>('[role="dialog"]')!;
  await user.click(within(tick).getByRole('checkbox'));
  await user.click(within(tick).getByRole('button', { name: 'Apply' }));
  await done;
  expect(dialogTitles()).toEqual(['Discard your input?']);
});
