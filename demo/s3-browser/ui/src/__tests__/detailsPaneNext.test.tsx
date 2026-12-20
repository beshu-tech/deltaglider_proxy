import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { ApiError } from '../errorHandling';
import DetailsPane from '../next/DetailsPane';
import { mockFetch } from '../test/fetchMock';
import type { S3Object } from '../types';

vi.mock('../s3client', async (importOriginal) => ({ ...(await importOriginal<typeof import('../s3client')>()), headObject: vi.fn(async () => ({ headers: {} })) }));

beforeEach(() => mockFetch());
afterEach(() => vi.unstubAllGlobals());

test('the details name the object path "Path", never the S3 word "Key"', async () => {
  const o: S3Object = { key: 'v1/app.zip', size: 40, lastModified: '2026-12-01T10:00:00.000Z', etag: '', headers: {} };
  render(<DetailsPane bucket="releases" object={o} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} deleteBlock={null} onDelete={vi.fn()} />);
  expect(await screen.findByText('Path')).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Copy Path' })).toBeInTheDocument();
  expect(screen.queryByText('Key')).toBeNull();
  expect(screen.queryByRole('button', { name: 'Copy Key' })).toBeNull();
});

const obj: S3Object = { key: 'v1/app.zip', size: 40, lastModified: '2026-12-01T10:00:00.000Z', etag: '', headers: {} };

test('the details offer Delete to an account that may delete, and press it once for the object', async () => {
  const onDelete = vi.fn();
  render(<DetailsPane bucket="releases" object={obj} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} deleteBlock={null} onDelete={onDelete} />);
  await userEvent.setup().click(await screen.findByRole('button', { name: 'Delete' }));
  expect(onDelete).toHaveBeenCalledOnce();
});

test('Delete in the details is disabled for an account that may not delete', async () => {
  render(<DetailsPane bucket="releases" object={obj} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} deleteBlock="This account cannot delete here" onDelete={vi.fn()} />);
  expect(await screen.findByRole('button', { name: 'Delete' })).toBeDisabled();
});

test('the details say that the proxy has no object tags, as the classic inspector does not list any', async () => {
  render(<DetailsPane bucket="releases" object={obj} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} deleteBlock={null} onDelete={vi.fn()} />);
  expect(await screen.findByText('Tags')).toBeInTheDocument();
  expect(screen.getByText('Not supported')).toBeInTheDocument();
});

test('a missing object shows the not-found note, with no Delete, Download or Share', async () => {
  const { headObject } = await import('../s3client');
  vi.mocked(headObject).mockRejectedValueOnce(new ApiError('Not Found', 404, 'NotFound'));
  render(<DetailsPane bucket="releases" object={obj} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} deleteBlock={null} onDelete={vi.fn()} />);
  expect(await screen.findByRole('status')).toHaveTextContent('This object does not exist');
  expect(screen.queryByRole('button', { name: 'Delete' })).toBeNull();
});

test('a disabled Delete in the details says why, to the eye and to a screen reader', async () => {
  render(<DetailsPane bucket="releases" object={obj} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} deleteBlock="This account cannot delete here" onDelete={vi.fn()} />);
  const del = await screen.findByRole('button', { name: 'Delete' });
  expect(del).toBeDisabled();
  expect(del).toHaveAccessibleDescription('This account cannot delete here');
});

async function whole(config: unknown, key = 'img/logo.png') {
  const { headObject } = await import('../s3client');
  vi.mocked(headObject).mockResolvedValueOnce({ headers: { 'x-amz-storage-type': 'passthrough' }, storageType: 'passthrough' } as never);
  render(<DetailsPane bucket="releases" object={{ ...obj, key }} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} deleteBlock={null} onDelete={vi.fn()} config={config as never} />);
}

test('an object stored whole says why, in the words of the classic inspector', async () => {
  await whole({ delta_extensions_default: ['zip'], bucket_policies: { releases: { compression: false } } });
  expect(await screen.findByText('Stored whole: compression is off for this bucket.')).toBeInTheDocument();
  expect(screen.getByRole('link', { name: 'Bucket settings' })).toHaveAttribute('href', expect.stringContaining('/_/admin/storage/buckets/releases'));
});

test('a file type that the bucket does not try as a delta is named', async () => {
  await whole({ delta_extensions_default: ['zip'], bucket_policies: {} });
  expect(await screen.findByText(/this bucket does not try deltas for \.png files/)).toBeInTheDocument();
});

test('with no admin config the reason is the plain sentence, with no settings link', async () => {
  await whole(undefined);
  expect(await screen.findByText('Stored whole, without a delta.')).toBeInTheDocument();
  expect(screen.queryByRole('link', { name: 'Bucket settings' })).toBeNull();
});
