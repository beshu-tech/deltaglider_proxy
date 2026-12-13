import { expect, test } from 'vitest';
import { customShareSeconds, MAX_SHARE_SECONDS, SHARE_LIFETIMES, shareExpiry, shareSeconds } from '../next/shareLinks';

test('the lifetimes are 1 hour, 24 hours, 7 days and Custom; 7 days is the server cap', () => {
  expect(SHARE_LIFETIMES.map((l) => l.label)).toEqual(['1 hour', '24 hours', '7 days', 'Custom']);
  expect(shareSeconds('7d', '', 'hours')).toEqual({ seconds: 604_800 });
  expect(MAX_SHARE_SECONDS).toBe(604_800);
});

test.each([
  ['1', 'seconds', { seconds: 1 }],
  ['7', 'days', { seconds: 604_800 }],
  ['168', 'hours', { seconds: 604_800 }],
  ['604800', 'seconds', { seconds: 604_800 }],
  ['604801', 'seconds', { error: 'A link works for 7 days at most' }],
  ['8', 'days', { error: 'A link works for 7 days at most' }],
  ['0', 'minutes', { error: 'Type a whole number of 1 or more' }],
  ['1.5', 'hours', { error: 'Type a whole number of 1 or more' }],
  ['-3', 'hours', { error: 'Type a whole number of 1 or more' }],
  ['', 'hours', { error: 'Type how long the link works' }],
] as const)('custom %s %s', (amount, unit, want) => {
  expect(customShareSeconds(amount, unit)).toEqual(want);
});

test('the expiry is the exact time, to the second', () => {
  const now = new Date('2026-12-13T10:00:00Z');
  expect(shareExpiry(now, 90, 'en-GB')).toBe(new Date('2026-12-13T10:01:30Z').toLocaleString('en-GB', { dateStyle: 'medium', timeStyle: 'medium' }));
});
