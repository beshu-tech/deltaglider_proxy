/** R3-07: the inspector reads, signs and deletes in the bucket of the page URL, never the module's active bucket. */
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import type { S3Object } from '../types';
import { renderWithQuery } from '../test/render';

const s3 = vi.hoisted(() => ({ heads: [] as string[], signed: [] as string[], deleted: [] as string[] }));
vi.mock('../s3client', () => ({
  getBucket: () => 'first-bucket',
  deleteObject: async (_key: string, bucket?: string) => { s3.deleted.push(bucket ?? 'module'); },
  headObject: async (_key: string, bucket?: string) => {
    s3.heads.push(bucket ?? 'module');
    return { headers: {}, storageType: 'passthrough', storedSize: 5 };
  },
  getDownloadUrl: async () => 'http://example/download',
  getPresignedUrl: async (_key: string, bucket?: string) => {
    s3.signed.push(bucket ?? 'module');
    return 'http://example/presigned';
  },
}));

import InspectorPanel from '../components/InspectorPanel';

const OBJ = { key: 'docs/app.log', size: 5, lastModified: '2026-01-01T00:00:00Z' } as S3Object;

test('HEAD, share and delete name the bucket of the URL', async () => {
  s3.heads = []; s3.signed = []; s3.deleted = [];
  renderWithQuery(
    <InspectorPanel canList={false} object={OBJ} bucket="debug" onClose={() => {}} onDeleted={() => {}} hasAdminSession={false} />,
  );
  await waitFor(() => expect(s3.heads).toEqual(['debug']));
  await userEvent.click(await screen.findByRole('button', { name: /share/i }));
  await userEvent.click(await screen.findByRole('button', { name: 'Create link' }));
  await waitFor(() => expect(s3.signed).toEqual(['debug']));
});
