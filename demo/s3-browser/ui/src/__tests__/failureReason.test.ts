import { describe, expect, test } from 'vitest';
import { failureCause, failureLine, failureReason } from '../failureReason';

describe('R32-7: a recorded failure shows its plain cause, not the library chain', () => {
  const CHAIN =
    'rewrite_failed: could not read object metadata: Storage error: Backend throttled: head_object throttled (status=503): service error (the backend did not answer in 5 tries)';

  test('a throttled backend', () => {
    expect(failureReason(CHAIN)).toBe('could not read object metadata: the backend was busy and did not answer in 5 tries');
    expect(failureCause(CHAIN)).toBe('busy');
  });

  test('a backend that does not answer', () => {
    const raw = 'source retrieve failed: Backend unavailable (timed out or unreachable): backend \'minio\': get_object on bucket \'b\': dispatch failure (the backend did not answer in 5 tries)';
    expect(failureReason(raw)).toBe('source retrieve failed: the backend did not answer in 5 tries');
    expect(failureCause(raw)).toBe('silent');
    expect(failureReason('put failed: dispatch failure')).toBe('put failed: the backend did not answer');
  });

  test('the line of a failure list has no code name, no chain and ends with a full stop', () => {
    const line = failureLine(CHAIN);
    expect(line).toBe('Could not read object metadata: the backend was busy and did not answer in 5 tries.');
    expect(line).not.toMatch(/Rewrite_failed|status=503|Storage error|dispatch failure/);
  });

  test('a text without a known chain is shown as it is', () => {
    expect(failureReason('copy of x failed: disk full')).toBe('copy of x failed: disk full');
    expect(failureCause('copy of x failed: disk full')).toBeNull();
    expect(failureReason('Bucket not found: nope-src')).toBe('The bucket nope-src does not exist');
  });
});
