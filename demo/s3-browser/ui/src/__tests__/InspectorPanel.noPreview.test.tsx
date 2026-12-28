// R41-4: classic Details says so when a file has no preview, with the sentence of the new interface.
import { screen } from '@testing-library/react';
import { expect, test, vi } from 'vitest';
import type { S3Object } from '../types';
import { renderWithQuery } from '../test/render';
import { previewPlan } from '../next/preview';

vi.mock('../s3client', () => ({
  getBucket: () => 'releases',
  deleteObject: vi.fn(),
  headObject: async () => ({ headers: {}, storageType: 'passthrough', storedSize: 7 }),
  downloadObject: vi.fn(),
  getPresignedUrl: async () => 'http://example/presigned',
  getObjectUrl: () => 'http://example/object',
}));

import InspectorPanel from '../components/InspectorPanel';

const row = (key: string): S3Object => ({ key, size: 100, lastModified: '2026-01-01T00:00:00Z', etag: '"e"', storageType: 'passthrough', storedSize: 100, headers: {} });
const show = (key: string) =>
  renderWithQuery(
    <InspectorPanel canList={false} canRead bucket="releases" onClose={() => {}} onDeleted={() => {}} onPreview={() => {}} hasAdminSession={false} object={row(key)} />,
  );

test('a PDF says that there is no preview, with the sentence that the new interface uses', async () => {
  show('docs/guide.pdf');
  const plan = previewPlan('docs/guide.pdf', 100);
  expect(plan.kind === 'none' && plan.text).toBeTruthy();
  expect(await screen.findByText('No preview for this file')).toBeInTheDocument();
  expect(screen.getByText(plan.kind === 'none' ? plan.text! : '')).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: /^Preview$/ })).toBeNull();
});

test('a binary file says that there is no preview', async () => {
  show('builds/blob.bin');
  expect(await screen.findByText('No preview for this file')).toBeInTheDocument();
});

test('a file with a preview keeps its Preview button and shows no note', async () => {
  show('notes/a.txt');
  expect(await screen.findByRole('button', { name: /Preview/ })).toBeInTheDocument();
  expect(screen.queryByText('No preview for this file')).toBeNull();
});
