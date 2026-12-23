import { plainError } from './plainError';
import { downBackendsSentences, type DownBackend } from './backendHealth';
import { relativeTime } from './utils';

/** What a dashboard says about the age of its figures; `stale`: the last refresh failed and the figures are old. */
export interface Freshness {
  text: string;
  stale: boolean;
}

/** Pure: what the down backends do and that their buckets are not in the storage figures. */
function downBackendsText(down: DownBackend[]): string {
  return `${downBackendsSentences(down)} ${down.length === 1 ? 'Its buckets are' : 'Their buckets are'} not in the storage figures.`;
}

/**
 * "Updated 5s ago", or, when the last refresh failed, that it failed and how old the figures on screen are.
 * With a backend down the storage figures miss its buckets, so the line says that and "Updated" is not claimed.
 * A panel that did not load (`notLoaded`, e.g. "Storage Savings") is named the same way: "Updated" is not claimed for it.
 * `updatedAt`: the time of the last good scrape (ms), 0 for none; `error`: the last refresh's error, if any. Pure.
 */
export function metricsFreshness(updatedAt: number, error: unknown, now: number, down: DownBackend[] = [], notLoaded = ''): Freshness | null {
  if (!updatedAt) return null;
  const age = relativeTime(updatedAt, { now });
  const unloaded = notLoaded ? `${notLoaded} did not load.` : '';
  if (!error && (down.length > 0 || unloaded)) {
    const lead = [unloaded, down.length > 0 ? downBackendsText(down) : ''].filter(Boolean).join(' ');
    return { text: `${lead} The other figures were updated ${age}`, stale: true };
  }
  if (!error) return { text: `Updated ${age}`, stale: false };
  const why = plainError(error, 'The proxy did not answer').text.split('. ')[0].replace(/\.$/, '');
  return { text: `The last refresh failed. ${why}. These figures are from ${age}`, stale: true };
}
