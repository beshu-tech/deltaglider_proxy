import { expect, test } from 'vitest';
import { ApiError } from '../errorHandling';
import { metricsFreshness } from '../metricsFreshness';

const NOW = Date.parse('2026-12-20T12:00:00Z');

test('a good scrape says when it was read; none says nothing', () => {
  expect(metricsFreshness(NOW - 5000, null, NOW)).toEqual({ text: 'Updated 5s ago', stale: false });
  expect(metricsFreshness(0, null, NOW)).toBeNull();
});

test('a failed refresh says so and gives the age of the figures on screen', () => {
  const f = metricsFreshness(NOW - 125_000, new ApiError('Metrics scrape failed', 503), NOW);
  expect(f?.stale).toBe(true);
  expect(f?.text).toMatch(/^The last refresh failed\. [^.]+\. These figures are from 2m.* ago$/);
});
