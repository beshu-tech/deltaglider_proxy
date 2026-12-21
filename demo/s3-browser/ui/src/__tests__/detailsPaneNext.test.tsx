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

// R7-4: an account that cannot read the object knows nothing of its size or metadata.
async function unreadable(object: S3Object) {
  const { headObject } = await import('../s3client');
  vi.mocked(headObject).mockClear();
  render(<DetailsPane bucket="releases" object={object} mode="beside" onClose={vi.fn()} canRead={false} canList={false} onShare={vi.fn()} deleteBlock={null} onDelete={vi.fn()} />);
  await screen.findByText('This account cannot read the object');
  // A HEAD of an object the account cannot read is a certain 403: none goes out.
  expect(headObject).not.toHaveBeenCalled();
  expect(screen.queryByText('Reading metadata')).toBeNull();
}

test('an object this account cannot read shows "—" for every unknown value, and says why once', async () => {
  await unreadable({ key: 'uploads/seed.bin', size: 0, lastModified: '', etag: '', headers: {} });
  const row = (label: string) => screen.getByText(label).closest('.kit-row') as HTMLElement;
  expect(row('Size')).toHaveTextContent('—');
  expect(row('On Disk')).toHaveTextContent('—');
  expect(row('Content Type')).toHaveTextContent('—');
  expect(row('Custom Metadata')).toHaveTextContent('—');
  expect(row('DeltaGlider Metadata')).toHaveTextContent('—');
  expect(screen.queryByText('0 B')).toBeNull();
  expect(screen.queryByText('None')).toBeNull();
  expect(screen.queryByText('…')).toBeNull();
  expect(screen.queryByText(/You do not have permission/)).toBeNull();
  expect(screen.getAllByText(/cannot read/i)).toHaveLength(1);
});

test('a listed object this account cannot read keeps the size the listing gave', async () => {
  await unreadable(obj);
  expect(screen.getByText('Size').closest('.kit-row')).toHaveTextContent('40 B');
  expect(screen.getByText('Custom Metadata').closest('.kit-row')).toHaveTextContent('—');
});

// R7-22: Stored As is the storage form (the list's word); the baseline is a sentence, never a second word.
test('an object whose HEAD hashes match reads Delta in Stored As and explains the baseline', async () => {
  const { headObject } = await import('../s3client');
  const sha = 'a'.repeat(64);
  vi.mocked(headObject).mockResolvedValueOnce({ headers: { 'x-amz-meta-dg-file-sha256': sha, 'x-amz-meta-dg-ref-sha256': sha }, storageType: 'delta', storedSize: 43 } as never);
  render(<DetailsPane bucket="releases" object={{ ...obj, storageType: 'delta', storedSize: 43 }} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} deleteBlock={null} onDelete={vi.fn()} />);
  expect(await screen.findByText(/Later versions in this folder are stored as deltas against this file/)).toBeInTheDocument();
  expect(screen.getByText('Stored As').closest('.kit-row')).toHaveTextContent('Delta');
  expect(screen.queryByText('Baseline')).toBeNull();
});
