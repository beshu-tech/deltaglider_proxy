// R16-8: a job-level failure names its bucket and says "the whole job", in both interfaces.
import { screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import FailuresList from '../components/jobs/FailuresList';
import { renderWithQuery } from '../test/render';

test('a job-level failure shows the bucket and "the whole job", never "(job-level)"', () => {
  renderWithQuery(<FailuresList data={{ failures: [{ id: 1, occurred_at: 1, bucket: 'ghost', object_key: '', error: 'The bucket ghost does not exist' }] }} />);
  expect(screen.getByText('ghost (the whole job)')).toBeInTheDocument();
  expect(document.body.textContent).not.toMatch(/job-level/);
});

test('an object failure keeps its bucket, key and destination', () => {
  renderWithQuery(<FailuresList data={{ failures: [{ id: 2, occurred_at: 1, bucket: 'releases', object_key: 'a.zip', dest_key: 'b/a.zip', error: 'boom' }] }} />);
  expect(screen.getByText('releases/a.zip → b/a.zip')).toBeInTheDocument();
});
