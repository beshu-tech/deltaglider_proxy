import { describe, expect, test } from 'vitest';
import { counterOf } from '../usageCounter';
import { bucketUsage, usageScan } from '../test/usage';

describe('counterOf: what a bucket counter says', () => {
  test('never scanned and all zero is unknown, not empty (a delete of an older object is clamped at 0)', () => {
    expect(counterOf(bucketUsage('releases'))).toBeNull();
    expect(counterOf(undefined)).toBeNull();
    expect(counterOf(null)).toBeNull();
  });

  test('never scanned with figures is an estimate', () => {
    expect(counterOf(bucketUsage('releases', { object_count: 2, logical_bytes: 20, stored_bytes: 10 }))).toEqual({
      object_count: 2,
      logical_bytes: 20,
      stored_bytes: 10,
      approximate: true,
    });
  });

  test('a scanned counter is exact, also when it is empty', () => {
    expect(counterOf(bucketUsage('releases', { never_scanned: false, last_scan_at: 1 }))).toEqual({ object_count: 0, logical_bytes: 0, stored_bytes: 0, approximate: false });
  });

  test('zeros after a scan snapshot that a busy scan left unstamped are empty, not unknown', () => {
    expect(counterOf(bucketUsage('releases', { scan: usageScan({ object_count: 0, logical_bytes: 0, stored_bytes: 0 }) }))).toEqual({ object_count: 0, logical_bytes: 0, stored_bytes: 0, approximate: true });
  });
});
