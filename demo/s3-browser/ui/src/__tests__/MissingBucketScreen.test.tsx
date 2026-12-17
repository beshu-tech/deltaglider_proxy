// R2-01: the classic screen tells a backend that does not answer from a bucket that is gone. The page title is the only h1 (R2-28).
import { render, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import MissingBucketScreen from '../screens/MissingBucketScreen';

test('an unavailable backend says so and offers Try Again', async () => {
  const retry = vi.fn();
  render(<MissingBucketScreen bucket="qa-scratch" buckets={['beshu']} onOpenBucket={vi.fn()} availability="unavailable" onRetry={retry} />);
  expect(screen.getByRole('heading', { level: 2 })).toHaveTextContent('Backend of qa-scratch does not answer');
  expect(screen.queryByText(/does not exist/)).toBeNull();
  await userEvent.click(screen.getByRole('button', { name: 'Try Again' }));
  expect(retry).toHaveBeenCalledTimes(1);
});

test('a missing bucket keeps its wording and has no Try Again', () => {
  render(<MissingBucketScreen bucket="nope" buckets={[]} onOpenBucket={vi.fn()} availability="missing" />);
  expect(screen.getByRole('heading', { level: 2 })).toHaveTextContent('No bucket named nope');
  expect(screen.queryByRole('button', { name: 'Try Again' })).toBeNull();
});
