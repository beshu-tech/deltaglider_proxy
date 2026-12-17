import { render, screen } from '@testing-library/react';
import type { ComponentProps } from 'react';
import { expect, test, vi } from 'vitest';
import UploadScreen from '../screens/UploadScreen';

const page = {} as Omit<ComponentProps<typeof UploadScreen>, 'canUpload' | 'bucketCount'>;

vi.mock('../components/UploadPage', () => ({ default: () => <div>upload page</div> }));

test('an account with no bucket is told so and asked to contact an administrator, not to pick another bucket (R3-22)', () => {
  render(<UploadScreen canUpload={false} bucketCount={0} {...page} />);
  expect(screen.getByText('There are no buckets')).toBeInTheDocument();
  expect(screen.getByText(/Ask an administrator for access/)).toBeInTheDocument();
  expect(document.body.textContent).not.toMatch(/pick another bucket/);
});

test('with buckets but no write permission the old text stays', () => {
  render(<UploadScreen canUpload={false} bucketCount={2} {...page} />);
  expect(screen.getByText('You cannot upload to this bucket')).toBeInTheDocument();
});
