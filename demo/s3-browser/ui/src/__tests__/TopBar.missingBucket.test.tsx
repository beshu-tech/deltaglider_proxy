/**
 * UX harvest D12: the missing-bucket screen kept a header that stated facts
 * about the bucket ("no-such-bucket · 0 B · 0 objects ⟳"). D51: on a phone
 * the header had no way to the upload page.
 */
import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import TopBar from '../components/TopBar';
import { renderWithQuery } from '../test/render';
import type { DeltaSummary } from '../deltaSummary';

const summary: DeltaSummary = {
  deltaCount: 3, referenceCount: 1, totalCount: 4, originalBytes: 1000, storedBytes: 700, referenceBytes: 0,
  savingsPct: 30, scannedAt: '2026-12-01T00:00:00Z', estimated: false, loading: false,
};

function bar(over: Partial<Parameters<typeof TopBar>[0]> = {}) {
  return renderWithQuery(
    <TopBar
      bucket="no-such-bucket"
      prefix=""
      onNavigate={() => {}}
      isMobile={false}
      onMenuClick={() => {}}
      onRefresh={() => {}}
      searchQuery=""
      onSearchChange={() => {}}
      refreshing={false}
      deltaSummary={summary}
      {...over}
    />,
  );
}

test('a missing bucket: no refresh and no savings in the header', () => {
  bar({ bucketMissing: true });
  expect(screen.queryByRole('button', { name: 'Refresh object list' })).toBeNull();
  expect(screen.queryByText(/smaller/)).toBeNull();
});

test('an existing bucket keeps them', () => {
  bar();
  expect(screen.getByRole('button', { name: 'Refresh object list' })).toBeInTheDocument();
});

test('a phone header has an upload button', () => {
  const onUpload = vi.fn();
  bar({ bucketMissing: false, isMobile: true, onUpload });
  screen.getByRole('button', { name: 'Upload files' }).click();
  expect(onUpload).toHaveBeenCalled();
});

test('a phone header has no shortcuts button: it left no room for the menu button at 320 px (R2-16)', () => {
  bar({ isMobile: true, onShowShortcuts: () => {} });
  expect(screen.queryByRole('button', { name: 'Keyboard shortcuts' })).toBeNull();
  bar({ isMobile: false, onShowShortcuts: () => {} });
  expect(screen.getByRole('button', { name: 'Keyboard shortcuts' })).toBeInTheDocument();
});

// R19-14: an account with no bucket has no folder to filter or refresh.
test('no buckets: no filter, no refresh, no "/" filter, and no menu button on a phone', async () => {
  bar({ bucket: '', noBuckets: true, onShowShortcuts: () => {} });
  expect(screen.queryByRole('button', { name: 'Filter this folder' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Refresh object list' })).toBeNull();
  await userEvent.setup().keyboard('/');
  expect(screen.queryByRole('textbox', { name: 'Filter objects and folders' })).toBeNull();
  expect(screen.getByRole('button', { name: 'Keyboard shortcuts' })).toBeInTheDocument();
  bar({ bucket: '', noBuckets: true, isMobile: true });
  expect(screen.queryByRole('button', { name: 'Open navigation menu' })).toBeNull();
});
