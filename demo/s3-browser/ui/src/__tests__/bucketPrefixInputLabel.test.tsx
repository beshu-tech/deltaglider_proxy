// axe `label-title-only` (R3-28): an input with a `title` and no <label> element fails, even with aria-labelledby.
import { render, screen } from '@testing-library/react';
import { expect, test } from 'vitest';
import BucketPrefixInput from '../components/BucketPrefixInput';

test('the bucket and prefix inputs are named by their label and carry no title', () => {
  render(<BucketPrefixInput what="Source" value={{ bucket: '', prefix: '' }} onChange={() => {}} buckets={['releases']} />);
  const [bucket, prefix] = screen.getAllByRole('combobox');
  expect(bucket).toHaveAccessibleName('Source bucket');
  expect(prefix).toHaveAccessibleName('Source prefix');
  for (const input of [bucket, prefix]) expect(input).not.toHaveAttribute('title');
});
