// R41-2: the Uploads summary does not call an empty dropped folder "refused".
import { render, screen } from '@testing-library/react';
import { expect, test, vi } from 'vitest';
import { UploadList } from '../next/UploadList';
import type { NextUploads } from '../next/useNextUploads';

const uploads = (refused: NextUploads['refused']) =>
  ({ queue: [], refused, skipped: [], awaiting: new Set(), removeRefused: vi.fn(), removeSkipped: vi.fn(), clearFinished: vi.fn() }) as unknown as NextUploads;

test('an empty folder row is counted as not uploaded, a refused file as refused', () => {
  const { rerender } = render(
    <UploadList onRetry={vi.fn()} uploads={uploads([{ id: '1', path: 'sub/empty/', reason: 'Not uploaded: S3 stores no empty folders', emptyFolder: true }])} />,
  );
  expect(screen.getByRole('status')).toHaveTextContent('1 empty folder not uploaded');
  expect(screen.getByRole('status')).not.toHaveTextContent('refused');
  rerender(<UploadList onRetry={vi.fn()} uploads={uploads([{ id: '2', path: 'big.bin', reason: 'Too large' }])} />);
  expect(screen.getByRole('status')).toHaveTextContent('1 file refused');
});
