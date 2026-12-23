/** R19-2: a bucket that another client deleted: the sentence, no backend text or request id, and the row goes. */
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import Sidebar from '../components/Sidebar';
import { ApiError } from '../errorHandling';
import { NavigationContext } from '../NavigationContext';
import { renderWithQuery } from '../test/render';

const state = vi.hoisted(() => ({ buckets: [{ name: 'releases', creationDate: '' }] as Array<{ name: string; creationDate: string }> }));

vi.mock('../s3client', async (importOriginal) => {
  const real = await importOriginal<typeof import('../s3client')>();
  return {
    ...real,
    listBuckets: async () => state.buckets,
    countBucketObjects: async () => ({ count: 0, truncated: false }),
    deleteBucket: async () => {
      state.buckets = [];
      throw new ApiError(
        'Delete bucket releases failed (404) [NoSuchBucket]: The specified bucket does not exist. (request-id: REQ-7)',
        404,
        'NoSuchBucket',
        'The specified bucket does not exist.',
      );
    },
  };
});

test('Delete of a bucket that is already gone says so and the row leaves the list', async () => {
  renderWithQuery(
    <NavigationContext.Provider value={{ navigate: vi.fn(), subPath: '' }}>
      <Sidebar onUploadClick={() => {}} onBucketChange={() => {}} canCreateBucket canDeleteBucket={() => true} canUpload canAdmin includeBucketOrigins={false} open onClose={() => {}} isMobile={false} />
    </NavigationContext.Provider>,
  );
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'Actions for bucket releases' }));
  await user.click(await screen.findByText(/Delete bucket/));
  await user.click(await screen.findByRole('button', { name: 'Delete' }));
  expect(await screen.findByText('This bucket no longer exists.')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('button', { name: 'Actions for bucket releases' })).toBeNull());
  expect(document.body).not.toHaveTextContent(/REQ-7|Failed to delete bucket|does not exist/);
});
