/** R38-13: the proxy does not support object tags (PutObjectTagging answers NotImplemented); the classic Tags section says so, as the new interface does. */
import { screen } from '@testing-library/react';
import { expect, test, vi } from 'vitest';
import type { S3Object } from '../types';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

vi.mock('../s3client', () => ({
  getBucket: () => 'releases',
  deleteObject: vi.fn(),
  headObject: async () => ({ headers: {}, storageType: 'passthrough', storedSize: 5 }),
  downloadObject: async () => new Blob(['x']),
  getPresignedUrl: async () => 'http://example/presigned',
  getObjectUrl: () => 'http://example/object',
}));

import InspectorPanel from '../components/InspectorPanel';

test('the Tags section says "Not supported", not "No tags available"', async () => {
  mockFetch().on('GET', '/_/api/admin/config', json({ delta_extensions_default: ['zip'], bucket_policies: {} }));
  const obj = { key: 'docs/README.txt', size: 5, lastModified: '2026-01-01T00:00:00Z' } as S3Object;
  renderWithQuery(<InspectorPanel canList={false} bucket="releases" object={obj} onClose={() => {}} onDeleted={() => {}} hasAdminSession />);
  expect(await screen.findByText('Not supported')).toBeInTheDocument();
  expect(screen.queryByText('No tags available')).toBeNull();
});
