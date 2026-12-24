/**
 * F60 (epic #146): when the presigned URL could not be made, the share dialog
 * showed the bare object URL under "Signed link ready — Expires in 7 days".
 * That URL is not signed and does not expire; it works only for a public
 * prefix. A failed signing is now an error, never a link that claims to be signed.
 */
import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test, vi } from 'vitest';
import type { S3Object } from '../types';
import { renderWithQuery } from '../test/render';

const s3 = vi.hoisted(() => ({
  getPresignedUrl: vi.fn(async (_key: string, _seconds?: number) => 'http://proxy/releases/builds/app.zip?X-Amz-Signature=abc'),
}));
vi.mock('../s3client', () => ({
  getBucket: () => 'releases',
  deleteObject: vi.fn(),
  headObject: async () => ({ headers: {}, storageType: 'delta', storedSize: 5 }),
  downloadObject: vi.fn(),
  getDownloadUrl: vi.fn(),
  getPresignedUrl: s3.getPresignedUrl,
  getObjectUrl: () => 'http://proxy/releases/builds/app.zip',
}));

import InspectorPanel from '../components/InspectorPanel';

afterEach(() => vi.restoreAllMocks());

const OBJ = { key: 'builds/app.zip', size: 5, lastModified: '2026-01-01T00:00:00Z' } as S3Object;

async function share() {
  const user = userEvent.setup();
  renderWithQuery(<InspectorPanel canList={false} bucket="releases" object={OBJ} onClose={() => {}} onDeleted={() => {}} hasAdminSession={false} />);
  await user.click(await screen.findByRole('button', { name: 'Share link' }));
  await user.click(await screen.findByRole('radio', { name: '7 days' }));
  await user.click(screen.getByRole('button', { name: 'Create link' }));
}

test('a signed link is shown with its expiry', async () => {
  await share();
  expect(await screen.findByText('Signed link ready')).toBeInTheDocument();
  expect(screen.getByTestId('share-url')).toHaveTextContent('X-Amz-Signature=abc');
  expect(screen.getByText(/Expires in 7 days/)).toBeInTheDocument();
});

test('when signing fails there is an error and no link that claims to be signed', async () => {
  s3.getPresignedUrl.mockRejectedValueOnce(new Error('no credentials'));
  await share();
  expect(await screen.findByText('Failed to generate link')).toBeInTheDocument();
  expect(screen.queryByText('Signed link ready')).toBeNull();
  expect(screen.queryByTestId('share-url')).toBeNull();
  expect(screen.queryByText(/Expires in/)).toBeNull();
});

test('the Share choices are the lifetimes of the new interface, and the end time is said before the link is made', async () => {
  const user = userEvent.setup();
  renderWithQuery(<InspectorPanel canList={false} bucket="releases" object={OBJ} onClose={() => {}} onDeleted={() => {}} hasAdminSession={false} />);
  await user.click(await screen.findByRole('button', { name: 'Share link' }));
  expect(screen.getAllByRole('radio').map((r) => r.getAttribute('value'))).toEqual(['1h', '24h', '7d', 'custom']);
  expect(screen.getByText(/Anyone with the link can download “app.zip” until [A-Z][a-z]{2} \d{1,2}, \d{4}, .+ [AP]M .+/)).toBeInTheDocument();
  await user.click(screen.getByRole('radio', { name: 'Custom' }));
  const amount = screen.getByRole('textbox', { name: 'Duration' });
  await user.clear(amount);
  await user.type(amount, '8');
  await user.click(screen.getByRole('combobox', { name: 'Unit' }));
  await user.click(await screen.findByText('Days'));
  expect(await screen.findByText('A link works for 7 days at most')).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Create link' })).toBeDisabled();
  await user.clear(amount);
  await user.type(amount, '90');
  await user.click(screen.getByRole('combobox', { name: 'Unit' }));
  await user.click(await screen.findByText('Minutes'));
  await user.click(screen.getByRole('button', { name: 'Create link' }));
  expect(s3.getPresignedUrl).toHaveBeenLastCalledWith('builds/app.zip', 'releases', 5400);
  expect(await screen.findByText(/Expires in 1h 30m/)).toBeInTheDocument();
});

// R23-4: the Share modal is a dialog with a name, in every phase (AntD gives every title the id "test-id" under test, so the link is checked, not the computed name).
function shareDialog() {
  const title = Array.from(document.querySelectorAll('.ant-modal-title')).find((t) => t.textContent === 'Share link');
  expect(title, 'the modal title').toBeDefined();
  const dialog = title!.closest('[role="dialog"]');
  expect(dialog).not.toBeNull();
  expect(dialog!.getAttribute('aria-labelledby')).toBe(title!.id);
}

test('the Share dialog has an accessible name', async () => {
  await share();
  expect(await screen.findByText('Signed link ready')).toBeInTheDocument();
  shareDialog();
});

test('the Share dialog has the name before a lifetime is chosen', async () => {
  const user = userEvent.setup();
  renderWithQuery(<InspectorPanel canList={false} bucket="releases" object={OBJ} onClose={() => {}} onDeleted={() => {}} hasAdminSession={false} />);
  await user.click(await screen.findByRole('button', { name: 'Share link' }));
  await screen.findByRole('radio', { name: '7 days' });
  shareDialog();
});
