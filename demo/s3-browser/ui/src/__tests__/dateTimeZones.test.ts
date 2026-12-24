import { afterAll, describe, expect, it, vi } from 'vitest';

const WHEN = Date.UTC(2026, 11, 24, 8, 51, 22);
const ZONES: [string, RegExp][] = [
  ['UTC', /^Dec 24, 2026, 8:51:22 AM UTC$/],
  ['Europe/Rome', /^Dec 24, 2026, 9:51:22 AM GMT\+1$/],
  ['America/Los_Angeles', /^Dec 24, 2026, 12:51:22 AM PST$/],
  ['Asia/Kolkata', /^Dec 24, 2026, 2:21:22 PM GMT\+5:30$/],
];
const before = process.env.TZ;

afterAll(() => {
  if (before === undefined) delete process.env.TZ;
  else process.env.TZ = before;
});

describe('the one date format in several zones', () => {
  it.each(ZONES)('%s: the date, the time and the zone name', async (zone, expected) => {
    process.env.TZ = zone;
    vi.resetModules();
    const { formatDateTime, agoWithDate, formatDateTimeBefore } = await import('../dateTime');
    expect(formatDateTime(WHEN)).toMatch(expected);
    expect(agoWithDate(WHEN, { now: WHEN + 300_000 })).toMatch(new RegExp(`^5m\\u00A0ago \\(${expected.source.slice(1, -1)}\\)$`));
    expect(formatDateTimeBefore(60, WHEN + 60_000)).toMatch(expected);
  });
});
