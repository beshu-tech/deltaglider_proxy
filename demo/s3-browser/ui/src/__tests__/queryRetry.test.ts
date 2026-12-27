import { expect, test } from 'vitest';
import { ApiError } from '../errorHandling';
import { queryClient, shouldRetryQuery } from '../queries/client';

const busy = new ApiError('The config database is busy', 503, 'config_db_busy');

test('a busy config database is not asked again: the server already waited for the lock', () => {
  expect(shouldRetryQuery(0, busy)).toBe(false);
  expect(shouldRetryQuery(0, new ApiError('locked', 503, 'config_db_locked'))).toBe(false);
});

test('any other failure gets one more try', () => {
  expect(shouldRetryQuery(0, new ApiError('boom', 500))).toBe(true);
  expect(shouldRetryQuery(0, new ApiError('down', 503, 'unavailable'))).toBe(true);
  expect(shouldRetryQuery(1, new ApiError('boom', 500))).toBe(false);
  expect(shouldRetryQuery(0, new Error('network'))).toBe(true);
});

test('the shared client uses that rule', () => {
  expect(queryClient.getDefaultOptions().queries?.retry).toBe(shouldRetryQuery);
});
