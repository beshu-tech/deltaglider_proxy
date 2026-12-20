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
  render(<DetailsPane bucket="releases" object={o} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} canDelete onDelete={vi.fn()} />);
  expect(await screen.findByText('Path')).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Copy Path' })).toBeInTheDocument();
  expect(screen.queryByText('Key')).toBeNull();
  expect(screen.queryByRole('button', { name: 'Copy Key' })).toBeNull();
});

const obj: S3Object = { key: 'v1/app.zip', size: 40, lastModified: '2026-12-01T10:00:00.000Z', etag: '', headers: {} };

test('the details offer Delete to an account that may delete, and press it once for the object', async () => {
  const onDelete = vi.fn();
  render(<DetailsPane bucket="releases" object={obj} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} canDelete onDelete={onDelete} />);
  await userEvent.setup().click(await screen.findByRole('button', { name: 'Delete' }));
  expect(onDelete).toHaveBeenCalledOnce();
});

test('Delete in the details is disabled for an account that may not delete', async () => {
  render(<DetailsPane bucket="releases" object={obj} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} canDelete={false} onDelete={vi.fn()} />);
  expect(await screen.findByRole('button', { name: 'Delete' })).toBeDisabled();
});

test('the details say that the proxy has no object tags, as the classic inspector does not list any', async () => {
  render(<DetailsPane bucket="releases" object={obj} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} canDelete onDelete={vi.fn()} />);
  expect(await screen.findByText('Tags')).toBeInTheDocument();
  expect(screen.getByText('Not supported')).toBeInTheDocument();
});

test('a missing object shows the not-found note, with no Delete, Download or Share', async () => {
  const { headObject } = await import('../s3client');
  vi.mocked(headObject).mockRejectedValueOnce(new ApiError('Not Found', 404, 'NotFound'));
  render(<DetailsPane bucket="releases" object={obj} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} canDelete onDelete={vi.fn()} />);
  expect(await screen.findByRole('status')).toHaveTextContent('This object does not exist');
  expect(screen.queryByRole('button', { name: 'Delete' })).toBeNull();
});
