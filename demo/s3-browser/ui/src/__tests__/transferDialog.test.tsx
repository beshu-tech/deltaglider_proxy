import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import TransferDialog from '../next/TransferDialog';

test('Copy To: focus starts on the first field, it says objects, and Enter copies to the folder typed', async () => {
  const user = userEvent.setup();
  const onConfirm = vi.fn();
  render(<TransferDialog action="copy" selection={{ folders: 0, objects: 2 }} buckets={['releases', 'logs']} bucket="releases" prefix="app/" onCancel={vi.fn()} onConfirm={onConfirm} />);
  const dialog = screen.getByRole('dialog', { name: 'Copy To' });
  expect(within(dialog).getByRole('combobox', { name: 'Bucket' })).toHaveFocus();
  expect(dialog).not.toHaveTextContent(/item/i);
  const folder = within(dialog).getByRole('textbox', { name: 'Folder' });
  await user.clear(folder);
  await user.type(folder, '/v2/{Enter}');
  expect(onConfirm).toHaveBeenCalledWith('releases', 'v2/');
  expect(within(dialog).getByRole('button', { name: 'Copy 2 Objects' })).toBeEnabled();
});
