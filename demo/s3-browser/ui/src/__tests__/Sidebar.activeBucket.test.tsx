/** R20-10: the open bucket is highlighted from the page's bucket, also when its backend is down. */
import { screen } from '@testing-library/react';
import { expect, test, vi } from 'vitest';
import Sidebar from '../components/Sidebar';
import { renderWithQuery } from '../test/render';

vi.mock('../s3client', async (importOriginal) => {
  const real = await importOriginal<typeof import('../s3client')>();
  return {
    ...real,
    getBucket: () => 'abc',
    setBucket: vi.fn(),
    listBuckets: async () => [
      { name: 'abc', creationDate: '' },
      { name: 'releases', creationDate: '', unavailable: true },
    ],
  };
});

test('the bucket the page shows is the highlighted row, not the stored one', async () => {
  renderWithQuery(
    <Sidebar
      onUploadClick={() => {}} onBucketChange={() => {}} onBucketNamesChanged={() => {}}
      activeBucket="releases"
      canCreateBucket={false} canDeleteBucket={() => false}
      canUpload canAdmin={false} open onClose={() => {}} isMobile={false}
    />,
  );
  const releases = (await screen.findByText('releases')).closest('button')!;
  const abc = screen.getByText('abc').closest('button')!;
  expect(releases.getAttribute('aria-current')).toBe('true');
  expect(abc.getAttribute('aria-current')).toBeNull();
});
