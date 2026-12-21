import { plainError } from './plainError';
import { relativeTime } from './utils';

/** What a dashboard says about the age of its figures; `stale`: the last refresh failed and the figures are old. */
export interface Freshness {
  text: string;
  stale: boolean;
}

/**
 * "Updated 5s ago", or, when the last refresh failed, that it failed and how old the figures on screen are.
 * `updatedAt`: the time of the last good scrape (ms), 0 for none; `error`: the last refresh's error, if any. Pure.
 */
export function metricsFreshness(updatedAt: number, error: unknown, now: number): Freshness | null {
  if (!updatedAt) return null;
  const age = relativeTime(updatedAt, { now });
  if (!error) return { text: `Updated ${age}`, stale: false };
  const why = plainError(error, 'The proxy did not answer').text.split('. ')[0].replace(/\.$/, '');
  return { text: `The last refresh failed. ${why}. These figures are from ${age}`, stale: true };
}
