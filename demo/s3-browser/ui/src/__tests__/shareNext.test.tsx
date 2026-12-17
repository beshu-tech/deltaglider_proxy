// Share links on the Objects screen: the row menu and the details pane open one dialog with the same lifetimes.
import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { invalidateListBucketsCache } from '../s3client';
import { mockBucketList } from '../test/buckets';
import { mockFetch } from '../test/fetchMock';
import { DELETER, showObjects } from '../test/objectsPage';

const { getPresignedUrl, headObject, writeClipboard } = vi.hoisted(() => ({
  getPresignedUrl: vi.fn(async (key: string, _bucket: string, seconds: number) => `https://proxy/${key}?X-Amz-Expires=${seconds}`),
  headObject: vi.fn(async () => ({ headers: {} })),
  writeClipboard: vi.fn(async () => {}),
}));
vi.mock('../s3client', async (importOriginal) => ({ ...(await importOriginal<typeof import('../s3client')>()), getPresignedUrl, headObject }));
vi.mock('../useCopyToClipboard', async (importOriginal) => ({ ...(await importOriginal<typeof import('../useCopyToClipboard')>()), writeClipboard }));

const OBJ = { key: 'a.txt', size: 3, lastModified: '2026-12-01T10:00:00.000Z', etag: '', headers: {} };

beforeEach(() => {
  invalidateListBucketsCache();
  mockBucketList(mockFetch(), ['releases']);
});
afterEach(() => vi.unstubAllGlobals());

async function lifetimes(dialog: HTMLElement) {
  return within(dialog).getAllByRole('radio').map((r) => r.closest('label')?.textContent);
}

test('the row menu and the details pane offer the same lifetimes in one dialog', async () => {
  const user = userEvent.setup();
  showObjects(DELETER, { s3: { objects: [OBJ], inspectorObject: OBJ } });
  await user.click(await screen.findByRole('button', { name: 'a.txt Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Share…' }));
  const fromRow = await lifetimes(await screen.findByRole('dialog', { name: 'Share Link' }));
  await user.keyboard('{Escape}');
  await vi.waitFor(() => expect(screen.queryByRole('dialog', { name: 'Share Link' })).toBeNull());
  const pane = screen.getByRole('complementary', { name: 'a.txt' });
  await user.click(within(pane).getByRole('button', { name: 'Share…' }));
  const fromPane = await lifetimes(await screen.findByRole('dialog', { name: 'Share Link' }));
  expect(fromRow).toEqual(['1 hour', '24 hours', '7 days', 'Custom']);
  expect(fromPane).toEqual(fromRow);
});

test('Copy Link signs for the chosen lifetime and the toast names the exact expiry', async () => {
  const user = userEvent.setup();
  showObjects(DELETER, { s3: { objects: [OBJ] } });
  await user.click(await screen.findByRole('button', { name: 'a.txt Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Share…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Share Link' });
  await user.click(within(dialog).getByRole('radio', { name: '1 hour' }));
  expect(within(dialog).getByText(/^Anyone with the link can download “a\.txt” until .*\b\d{1,2}:\d{2}:\d{2}/)).toBeInTheDocument();
  await user.click(within(dialog).getByRole('button', { name: 'Copy Link' }));
  expect(getPresignedUrl).toHaveBeenCalledWith('a.txt', 'releases', 3600);
  expect(writeClipboard).toHaveBeenCalledWith('https://proxy/a.txt?X-Amz-Expires=3600');
  expect(await screen.findByText(/^Link copied, it works until .*\b\d{1,2}:\d{2}:\d{2}/)).toBeInTheDocument();
  await vi.waitFor(() => expect(screen.queryByRole('dialog', { name: 'Share Link' })).toBeNull());
});

test('a copied link gives focus back to the Share… that opened the dialog', async () => {
  const user = userEvent.setup();
  showObjects(DELETER, { s3: { objects: [OBJ], inspectorObject: OBJ } });
  const share = within(await screen.findByRole('complementary', { name: 'a.txt' })).getByRole('button', { name: 'Share…' });
  await user.click(share);
  const dialog = await screen.findByRole('dialog', { name: 'Share Link' });
  await user.click(within(dialog).getByRole('button', { name: 'Copy Link' }));
  await vi.waitFor(() => expect(screen.queryByRole('dialog', { name: 'Share Link' })).toBeNull());
  await vi.waitFor(() => expect(share).toHaveFocus());
});

test('Custom refuses more than 7 days, and accepts 1 second', async () => {
  const user = userEvent.setup();
  showObjects(DELETER, { s3: { objects: [OBJ] } });
  await user.click(await screen.findByRole('button', { name: 'a.txt Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Share…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Share Link' });
  await user.click(within(dialog).getByRole('radio', { name: 'Custom' }));
  const amount = within(dialog).getByRole('textbox', { name: 'Duration' });
  await user.clear(amount);
  await user.type(amount, '8');
  await user.selectOptions(within(dialog).getByRole('combobox', { name: 'Unit' }), 'days');
  expect(within(dialog).getByText('A link works for 7 days at most')).toBeInTheDocument();
  expect(amount).toHaveAttribute('aria-invalid', 'true');
  expect(within(dialog).getByRole('button', { name: 'Copy Link' })).toBeDisabled();
  await user.clear(amount);
  await user.type(amount, '1');
  await user.selectOptions(within(dialog).getByRole('combobox', { name: 'Unit' }), 'seconds');
  await user.click(within(dialog).getByRole('button', { name: 'Copy Link' }));
  expect(getPresignedUrl).toHaveBeenCalledWith('a.txt', 'releases', 1);
});

test('a link the proxy cannot sign keeps the dialog and says why', async () => {
  getPresignedUrl.mockRejectedValueOnce(new Error('no keys'));
  const user = userEvent.setup();
  showObjects(DELETER, { s3: { objects: [OBJ] } });
  await user.click(await screen.findByRole('button', { name: 'a.txt Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Share…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Share Link' });
  await user.click(within(dialog).getByRole('button', { name: 'Copy Link' }));
  expect(await within(dialog).findByRole('alert')).toHaveTextContent(/./);
  expect(writeClipboard).not.toHaveBeenCalled();
});
