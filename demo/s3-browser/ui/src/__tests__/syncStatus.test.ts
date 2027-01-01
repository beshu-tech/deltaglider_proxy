import { expect, test } from 'vitest';
import { syncProblem, type SyncStatus } from '../syncStatus';
import { SYNC_STATUS_SERVER } from '../test/syncStatusFixture';

const OK: SyncStatus = SYNC_STATUS_SERVER.healthy;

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

test('a copy from an instance in the other IAM mode shows the server text', () => {
  const text = 'The sync bucket is also used by instances in GUI mode. This instance is declarative.';
  expect(syncProblem({ ...OK, healthy: false, iam_mode_conflict: text })).toBe(text);
});
