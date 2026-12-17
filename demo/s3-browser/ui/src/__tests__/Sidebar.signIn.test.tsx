/** R3-13: keys that do not sign in say "sign in", in the sidebar and in the listing, never raw S3 text or "No objects yet". */
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import Sidebar from '../components/Sidebar';
import ListingPlaceholder from '../screens/ListingPlaceholder';
import { renderWithQuery } from '../test/render';

vi.mock('../s3client', async (importOriginal) => {
  const real = await importOriginal<typeof import('../s3client')>();
  return {
    ...real,
    getBucket: () => '',
    setBucket: vi.fn(),
    listBuckets: async () => {
      throw Object.assign(new Error('The request signature we calculated does not match'), { name: 'SignatureDoesNotMatch', Code: 'SignatureDoesNotMatch', $metadata: { httpStatusCode: 403 } });
    },
  };
});

test('the sidebar asks to sign in and does not show the raw S3 text', async () => {
  const onSignIn = vi.fn();
  const onSignInNeeded = vi.fn();
  renderWithQuery(
    <Sidebar
      onUploadClick={() => {}} onBucketChange={() => {}} canCreateBucket={false} canDeleteBucket={() => false}
      canUpload={false} canAdmin={false} open onClose={() => {}} isMobile={false}
      onSignIn={onSignIn} onSignInNeeded={onSignInNeeded}
    />,
  );
  expect(await screen.findByText('Sign in to see buckets')).toBeInTheDocument();
  expect(screen.queryByText(/SignatureDoesNotMatch/)).toBeNull();
  expect(screen.queryByText(/storage backend may be unavailable/)).toBeNull();
  await waitFor(() => expect(onSignInNeeded).toHaveBeenLastCalledWith(true));
  await userEvent.setup().click(screen.getByRole('button', { name: 'Sign in' }));
  expect(onSignIn).toHaveBeenCalled();
});

test('the listing asks to sign in instead of "No objects yet"', async () => {
  const onSignIn = vi.fn();
  renderWithQuery(
    <ListingPlaceholder
      bucket="" prefix="" searchQuery="" loading={false} error={null} onlyHiddenEntries={false} bucketCount={null}
      signInNeeded onSignIn={onSignIn}
      canUpload canList canCreateBucket={false} canAdmin={false}
      onReload={() => {}} onNavigate={() => {}} onUpload={() => {}} onCreateBucket={() => {}}
    />,
  );
  expect(screen.getByText('Sign in to see objects')).toBeInTheDocument();
  expect(screen.queryByText(/No objects yet/)).toBeNull();
  await userEvent.setup().click(screen.getByRole('button', { name: 'Sign in' }));
  expect(onSignIn).toHaveBeenCalled();
});
