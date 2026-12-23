/** R19-20: an account with no bucket and nothing to add gets no sidebar column; a failed list keeps its retry. */
import { screen, waitFor } from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import Sidebar from '../components/Sidebar';
import { renderWithQuery } from '../test/render';

const listBuckets = vi.fn();
vi.mock('../s3client', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../s3client')>()),
  getBucket: () => '',
  setBucket: vi.fn(),
  listBuckets: (...a: unknown[]) => listBuckets(...a),
}));
afterEach(() => listBuckets.mockReset());

const sidebar = (over: Partial<Parameters<typeof Sidebar>[0]> = {}) =>
  renderWithQuery(
    <Sidebar onUploadClick={() => {}} onBucketChange={() => {}} canCreateBucket={false} canDeleteBucket={() => false} canUpload={false} canAdmin={false} open onClose={() => {}} isMobile={false} hideWhenEmpty {...over} />,
  );

test('an empty list with nothing to add leaves no column', async () => {
  listBuckets.mockResolvedValue([]);
  const { container } = sidebar();
  await waitFor(() => expect(listBuckets).toHaveBeenCalled());
  expect(screen.queryByText(/^Buckets \(/)).toBeNull();
  expect(container.querySelector('aside')).toBeNull();
});

test('the column stays while the list is not empty', async () => {
  listBuckets.mockResolvedValue([{ name: 'releases' }]);
  sidebar({ hideWhenEmpty: false });
  expect(await screen.findByText('Buckets (1)')).toBeInTheDocument();
});

test('a failed list keeps its retry even when the page thinks the list is empty', async () => {
  listBuckets.mockRejectedValue(new Error('backend down'));
  sidebar();
  expect(await screen.findByRole('button', { name: 'Retry' })).toBeInTheDocument();
});
