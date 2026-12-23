import { expect, test } from 'vitest';
import { ApiError } from '../errorHandling';
import { metricsFreshness } from '../metricsFreshness';

const NOW = Date.parse('2026-12-20T12:00:00Z');

test('a good scrape says when it was read; none says nothing', () => {
  expect(metricsFreshness(NOW - 5000, null, NOW)).toEqual({ text: 'Updated 5s ago', stale: false });
  expect(metricsFreshness(0, null, NOW)).toBeNull();
});

test('a failed refresh says so and gives the age of the figures on screen', () => {
  const f = metricsFreshness(NOW - 125_000, new ApiError('Metrics scrape failed', 503), NOW);
  expect(f?.stale).toBe(true);
  expect(f?.text).toMatch(/^The last refresh failed\. [^.]+\. These figures are from 2m.*\u00A0ago$/);
});

test('a down backend is said instead of "Updated", and a failed refresh still wins', () => {
  const one = [{ name: 'hetzner', status: 'unreachable' as const }];
  const two = [...one, { name: 'aws-dr', status: 'auth-rejected' as const }];
  expect(metricsFreshness(NOW - 5000, null, NOW, one)).toEqual({
    text: 'The backend “hetzner” does not answer. Its buckets are not in the storage figures. The other figures were updated 5s ago',
    stale: true,
  });
  expect(metricsFreshness(NOW - 5000, null, NOW, two)?.text).toBe(
    'The backend “hetzner” does not answer. The backend “aws-dr” refuses the proxy’s credentials. Their buckets are not in the storage figures. The other figures were updated 5s ago',
  );
  expect(metricsFreshness(NOW - 5000, new ApiError('Metrics scrape failed', 503), NOW, one)?.text).toMatch(/^The last refresh failed\./);
});

test('R19-15: a panel that did not load is named, and "Updated" is not claimed for it', () => {
  expect(metricsFreshness(NOW - 5000, null, NOW, [], 'Storage Savings')).toEqual({
    text: 'Storage Savings did not load. The other figures were updated 5s\u00A0ago',
    stale: true,
  });
  const one = [{ name: 'hetzner', status: 'unreachable' as const }];
  expect(metricsFreshness(NOW - 5000, null, NOW, one, 'Storage Savings')?.text).toMatch(/^Storage Savings did not load\. The backend “hetzner” does not answer\./);
  expect(metricsFreshness(NOW - 5000, new ApiError('Metrics scrape failed', 503), NOW, [], 'Storage Savings')?.text).toMatch(/^The last refresh failed\./);
});
