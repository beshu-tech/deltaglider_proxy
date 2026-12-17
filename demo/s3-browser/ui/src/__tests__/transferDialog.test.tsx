import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import TransferDialog from '../next/TransferDialog';
import { folderRowKey } from '../rowKey';

test('Copy To: focus starts on the first field, it says objects, and Enter copies to the folder typed', async () => {
  const user = userEvent.setup();
  const onConfirm = vi.fn().mockResolvedValue(null);
  render(<TransferDialog action="copy" selection={{ folders: 0, objects: 2 }} selectionKeys={[]} buckets={['releases', 'logs']} bucket="releases" prefix="app/" onCancel={vi.fn()} onStop={vi.fn()} onConfirm={onConfirm} />);
  const dialog = screen.getByRole('dialog', { name: 'Copy To' });
  expect(within(dialog).getByRole('combobox', { name: 'Bucket' })).toHaveFocus();
  expect(dialog).not.toHaveTextContent(/item/i);
  const folder = within(dialog).getByRole('textbox', { name: 'Folder' });
  await user.clear(folder);
  await user.type(folder, '/v2/{Enter}');
  expect(onConfirm).toHaveBeenCalledWith('releases', 'v2/');
  expect(within(dialog).getByRole('button', { name: 'Copy 2 Objects' })).toBeEnabled();
});

test('Move To: a refused run keeps the dialog, the folder typed and the reason; Stop shows while it runs', async () => {
  const user = userEvent.setup();
  let answer: (message: string | null) => void = () => {};
  const onConfirm = vi.fn(() => new Promise<string | null>((done) => { answer = done; }));
  const onStop = vi.fn();
  render(<TransferDialog action="move" selection={{ folders: 0, objects: 1 }} selectionKeys={[]} buckets={['releases']} bucket="releases" prefix="" onCancel={vi.fn()} onStop={onStop} onConfirm={onConfirm} />);
  const dialog = screen.getByRole('dialog', { name: 'Move To' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Folder' }), 'archive{Enter}');
  expect(within(dialog).getByRole('status')).toHaveTextContent('Moving…');
  await user.click(within(dialog).getByRole('button', { name: 'Stop' }));
  expect(onStop).toHaveBeenCalled();
  answer('You do not have permission to do this. Ask an administrator for access. No object was moved');
  expect(await within(dialog).findByRole('alert')).toHaveTextContent('No object was moved');
  expect(within(dialog).getByRole('textbox', { name: 'Folder' })).toHaveValue('archive');
  expect(within(dialog).getByRole('button', { name: 'Cancel' })).toBeEnabled();
});

test('Move To refuses a folder into itself or below it, and says why (R1-05)', async () => {
  const user = userEvent.setup();
  const onConfirm = vi.fn().mockResolvedValue(null);
  render(<TransferDialog action="move" selection={{ folders: 1, objects: 0 }} selectionKeys={[folderRowKey('debug/builds/')]} buckets={['releases']} bucket="releases" prefix="debug/" onCancel={vi.fn()} onStop={vi.fn()} onConfirm={onConfirm} />);
  const dialog = screen.getByRole('dialog', { name: 'Move To' });
  const go = within(dialog).getByRole('button', { name: 'Move 1 Folder' });
  expect(go).toBeEnabled();
  const folder = within(dialog).getByRole('textbox', { name: 'Folder' });
  await user.clear(folder);
  await user.type(folder, 'debug/builds/');
  expect(within(dialog).getByRole('alert')).toHaveTextContent('A folder cannot go into itself');
  expect(go).toBeDisabled();
  await user.type(folder, '{Enter}');
  expect(onConfirm).not.toHaveBeenCalled();
});
