import { render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import DetailsPane from '../next/DetailsPane';
import { mockFetch } from '../test/fetchMock';
import type { S3Object } from '../types';

vi.mock('../s3client', async (importOriginal) => ({ ...(await importOriginal<typeof import('../s3client')>()), headObject: vi.fn(async () => ({ headers: {} })) }));

beforeEach(() => mockFetch());
afterEach(() => vi.unstubAllGlobals());

test('the details name the object path "Path", never the S3 word "Key"', async () => {
  const o: S3Object = { key: 'v1/app.zip', size: 40, lastModified: '2026-12-01T10:00:00.000Z', etag: '', headers: {} };
  render(<DetailsPane bucket="releases" object={o} mode="beside" onClose={vi.fn()} canRead onShare={vi.fn()} />);
  expect(await screen.findByText('Path')).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Copy Path' })).toBeInTheDocument();
  expect(screen.queryByText('Key')).toBeNull();
  expect(screen.queryByRole('button', { name: 'Copy Key' })).toBeNull();
});
