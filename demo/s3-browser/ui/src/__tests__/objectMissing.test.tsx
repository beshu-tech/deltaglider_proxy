/** R3-08: a link to an object that is not there says so and offers no download, share or delete. */
import { render, screen } from '@testing-library/react';
import { expect, test, vi } from 'vitest';
import DetailsPane from '../next/DetailsPane';
import InspectorPanel from '../components/InspectorPanel';
import { ApiError } from '../errorHandling';
import { mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import type { S3Object } from '../types';

vi.mock('../s3client', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../s3client')>()),
  getBucket: () => 'debug',
  headObject: async () => { throw new ApiError('Not found', 404, 'NotFound'); },
}));

const OBJ = { key: 'docs/gone.log', size: 0, lastModified: '', headers: {} } as S3Object;

test('the new pane says the object does not exist and has no Download or Share', async () => {
  mockFetch();
  render(<DetailsPane bucket="releases" object={OBJ} mode="beside" onClose={vi.fn()} canRead onShare={vi.fn()} />);
  expect(await screen.findByText(/This object does not exist/)).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: /Download/ })).toBeNull();
  expect(screen.queryByRole('button', { name: /Share/ })).toBeNull();
});

test('the classic panel says the object does not exist and has no Download, Share or Delete', async () => {
  mockFetch();
  renderWithQuery(<InspectorPanel object={OBJ} bucket="debug" onClose={() => {}} onDeleted={() => {}} hasAdminSession={false} canDelete />);
  expect(await screen.findByText(/This object does not exist/)).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: /Download/ })).toBeNull();
  expect(screen.queryByRole('button', { name: /Share/ })).toBeNull();
  expect(screen.queryByRole('button', { name: /Delete object/ })).toBeNull();
});
