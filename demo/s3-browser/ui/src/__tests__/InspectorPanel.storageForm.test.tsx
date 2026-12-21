/** R8-11, R8-12: the classic Details card follows the storage form, with the same words as the new UI. */
import { screen } from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import type { S3Object } from '../types';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

let head: { headers: Record<string, string>; storageType: string; storedSize: number } = { headers: {}, storageType: 'delta', storedSize: 700 };

vi.mock('../s3client', () => ({
  getBucket: () => 'releases',
  deleteObject: vi.fn(),
  headObject: async () => head,
  downloadObject: async () => new Blob(['x']),
  getPresignedUrl: async () => 'http://example/presigned',
  getObjectUrl: () => 'http://example/object',
}));

import InspectorPanel from '../components/InspectorPanel';

const OBJ = { key: 'builds/build-1.0.1.zip', size: 100000, lastModified: '2026-01-01T00:00:00Z' } as S3Object;
const OFF = { delta_extensions_default: ['zip'], bucket_policies: { releases: { compression: false } } };

function open() {
  mockFetch().on('GET', '/_/api/admin/config', json(OFF));
  renderWithQuery(<InspectorPanel canList={false} bucket="releases" object={OBJ} onClose={() => {}} onDeleted={() => {}} hasAdminSession />);
}

afterEach(() => {
  head = { headers: {}, storageType: 'delta', storedSize: 700 };
});

test('a delta object of a compression-off bucket shows its delta facts', async () => {
  open();
  expect(await screen.findByText('Delta')).toBeInTheDocument();
  expect(screen.getByTestId('inspector-headline')).toHaveTextContent('99.3%');
  expect(screen.getByText('Stored as a delta against this folder’s baseline')).toBeInTheDocument();
  expect(screen.queryByText(/compression is off/i)).not.toBeInTheDocument();
});

test('a compression-off bucket still shows an original object as Original', async () => {
  head = { headers: {}, storageType: 'passthrough', storedSize: 100000 };
  open();
  expect(await screen.findByText('Original')).toBeInTheDocument();
  expect(screen.getByText(/compression is off for this bucket/i)).toBeInTheDocument();
});

test('a baseline shows the storage form only, and "baseline" only in the sentence', async () => {
  head = { headers: { 'x-amz-meta-dg-file-sha256': 'aa', 'x-amz-meta-dg-ref-sha256': 'aa' }, storageType: 'delta', storedSize: 700 };
  open();
  expect(await screen.findByText('Delta')).toBeInTheDocument();
  expect(screen.getByText('Later versions in this folder are stored as deltas against this file')).toBeInTheDocument();
  expect(screen.queryByText('Baseline')).not.toBeInTheDocument();
  expect(screen.queryByText(/stored whole/i)).not.toBeInTheDocument();
  expect(screen.queryByTestId('inspector-headline')).not.toBeInTheDocument();
});
