import { expect, test } from 'vitest';
import { syncProblem, type SyncStatus } from '../syncStatus';

const OK: SyncStatus = { healthy: true, pending_upload: false, push_error: null, pull_error: null, last_error_at: null, last_pull_ok_at: 1, last_push_ok_at: 1 };

test('a healthy or unread sync has no problem', () => {
  expect(syncProblem(OK)).toBeNull();
  expect(syncProblem(null)).toBeNull();
  expect(syncProblem(undefined)).toBeNull();
});

test('an upload error and a pull error are both named, with the time', () => {
  const text = syncProblem({ ...OK, healthy: false, push_error: 'Upload failed: NoSuchKey', pull_error: 'Download failed: timeout', last_error_at: 1_798_700_000 });
  expect(text).toContain('Upload failed: NoSuchKey');
  expect(text).toContain('Download failed: timeout');
  expect(text).toMatch(/2027|2026/);
});

test('a parked upload without an error says that a change waits', () => {
  expect(syncProblem({ ...OK, healthy: false, pending_upload: true })).toBe('A change waits for the next upload to the sync bucket');
});
