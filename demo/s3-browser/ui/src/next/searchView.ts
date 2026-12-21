// Search Bucket… of the new interface: the URL, the state of a scan and its words. Pure but two small in-memory stores.
import { registerIdentityCache } from '../identityCaches';
import type { SearchMatch, SearchResponse } from '../adminApi';
import { count } from '../bulkBatches';
import { withParams } from '../nextUi';
import { noun, numericCompare } from '../utils';

const VIEW_PARAM = 'view';
const VIEW_SEARCH = 'search';
const FIND_PARAM = 'find';

/** The matches one view keeps; the scan stops there and asks for a narrower text. */
export const MAX_SHOWN = 5000;

/** The search view of a query string: open or not, and its text. */
export function parseSearchView(search: string): { open: boolean; q: string } {
  const p = new URLSearchParams(search.startsWith('?') ? search.slice(1) : search);
  return { open: p.get(VIEW_PARAM) === VIEW_SEARCH, q: p.get(FIND_PARAM) ?? '' };
}

/** An Objects-screen URL with the search view open on `q` (null closes it). */
export function withSearchView(url: string, q: string | null): string {
  return withParams(url, { [VIEW_PARAM]: q === null ? null : VIEW_SEARCH, [FIND_PARAM]: q || null });
}

/** The matches in the order of the folder list: by key, numbers by value (`1.62.0` before `1.610.0`). */
export function sortedMatches(matches: SearchMatch[]): SearchMatch[] {
  return matches.slice().sort((a, b) => numericCompare(a.key, b.key));
}

/** What the search covers, in words. */
export function searchScope(bucket: string, prefix: string): string {
  return `in ${bucket}/${prefix}, including subfolders`;
}

/** The folder of a key (`a/b/` of `a/b/c.txt`). */
export function folderOf(key: string): string {
  return key.slice(0, key.lastIndexOf('/') + 1);
}

export type SearchStatus = 'idle' | 'running' | 'stopped' | 'failed' | 'complete';

export interface SearchState {
  status: SearchStatus;
  matches: SearchMatch[];
  /** Keys read so far (only keys this sign-in may see). */
  scanned: number;
  /** Where the next request goes on; null before the first answer and at the end. */
  cursor: string | null;
  /** The words of the last failure. */
  error: string | null;
  /** The scan stopped at MAX_SHOWN matches. */
  limited: boolean;
  /** The server runs two searches of this session already: the scan retries the same cursor. */
  waiting: boolean;
}

export const IDLE: SearchState = { status: 'idle', matches: [], scanned: 0, cursor: null, error: null, limited: false, waiting: false };

export type SearchEvent =
  | { type: 'start' }
  | { type: 'resume' }
  | { type: 'page'; page: SearchResponse }
  | { type: 'busy' }
  | { type: 'stop' }
  | { type: 'fail'; error: string };

/** The next state. A page that comes after Stop is dropped: the scan resumes from the cursor it had. */
export function searchReducer(s: SearchState, e: SearchEvent): SearchState {
  switch (e.type) {
    case 'start':
      return { ...IDLE, status: 'running' };
    case 'resume':
      return s.status === 'stopped' || s.status === 'failed' ? { ...s, status: 'running', error: null } : s;
    case 'page': {
      if (s.status !== 'running') return s;
      const matches = [...s.matches, ...e.page.matches].slice(0, MAX_SHOWN);
      const limited = !e.page.complete && matches.length >= MAX_SHOWN;
      return {
        ...s,
        matches,
        scanned: s.scanned + e.page.scanned,
        cursor: e.page.complete ? null : e.page.cursor,
        status: e.page.complete ? 'complete' : limited ? 'stopped' : 'running',
        limited,
        waiting: false,
      };
    }
    case 'busy':
      return s.status === 'running' ? { ...s, waiting: true } : s;
    case 'stop':
      return s.status === 'running' ? { ...s, status: 'stopped', waiting: false } : s;
    case 'fail':
      return s.status === 'running' ? { ...s, status: 'failed', error: e.error, waiting: false } : s;
  }
}

/** The line under the search field. */
export function searchCaption(s: SearchState): string {
  const scanned = `${count(s.scanned)} ${noun(s.scanned, 'object')}`;
  const found = `${count(s.matches.length)} ${noun(s.matches.length, 'match', 'matches')}`;
  switch (s.status) {
    case 'idle':
      return '';
    case 'running':
      return s.waiting
        ? `Waiting: this session runs two searches already, so this one retries in a moment. ${scanned} scanned, ${found}`
        : `Searching… ${scanned} scanned, ${found}`;
    case 'complete':
      return `${found} in ${scanned}`;
    case 'stopped':
    case 'failed':
      return s.limited
        ? `Partial: stopped after ${scanned} at ${count(MAX_SHOWN)} matches. Use a longer text to narrow the search`
        : `Partial: stopped after ${scanned}, ${found}`;
  }
}

/** The placeholder when no match is shown; null while a table or the failure state shows. */
export function searchPlaceholder(s: SearchState, q: string, scope: string): { title: string; text: string } | null {
  if (s.matches.length > 0 || s.status === 'failed') return null;
  switch (s.status) {
    case 'idle':
      // A link or a reload fills the field but starts no scan: say what Enter will search for.
      return q === ''
        ? { title: 'Search Objects', text: `Type part of a name and press Enter to search ${scope}` }
        : { title: 'Search Objects', text: `Press Enter to search ${scope} for “${q}”` };
    case 'running':
      return { title: 'Searching…', text: searchCaption(s) };
    case 'stopped':
      return { title: 'No Match Yet', text: `${searchCaption(s)}. Continue to search the rest` };
    case 'complete':
      return { title: 'No Results Found', text: `No object ${scope} holds “${q}”` };
  }
}

/** The live announcement for a state: a new status at once, the counts of a running scan at most every `everyMs`. */
export function nextAnnouncement(
  s: SearchState,
  last: { status: SearchStatus; at: number } | null,
  now: number,
  everyMs = 3000,
): string | null {
  const changed = last === null || last.status !== s.status;
  if (s.status === 'idle') return null;
  if (s.status === 'running') {
    if (changed) return 'Searching';
    return now - last.at >= everyMs ? searchCaption(s) : null;
  }
  if (!changed) return null;
  if (s.status === 'complete') return `Search complete: ${searchCaption(s)}`;
  if (s.status === 'failed') return `Search failed: ${s.error ?? ''} ${searchCaption(s)}`.trim();
  return `Search stopped. ${searchCaption(s)}`;
}

const searchKey = (bucket: string, prefix: string, q: string) => `${bucket}\u0000${prefix}\u0000${q}`;

// The last scan of each search, kept for this page load: Back from an object shows it again (no new scan).
const memory = new Map<string, SearchState>();
const MEMORY_MAX = 10;

export function rememberSearch(bucket: string, prefix: string, q: string, s: SearchState): void {
  const key = searchKey(bucket, prefix, q);
  memory.delete(key);
  // A scan that was running when the view closed comes back stopped: only the user starts a scan.
  memory.set(key, s.status === 'running' ? { ...s, status: 'stopped' } : s);
  while (memory.size > MEMORY_MAX) memory.delete(memory.keys().next().value as string);
}

export function recallSearch(bucket: string, prefix: string, q: string): SearchState | null {
  return memory.get(searchKey(bucket, prefix, q)) ?? null;
}

// A start asked for by a user action that opens the view (Enter in Go To); a reload asks for none.
let pendingStart: string | null = null;

// Another user of the tab sees none of it.
registerIdentityCache(() => {
  memory.clear();
  pendingStart = null;
});

export function requestSearchStart(bucket: string, prefix: string, q: string): void {
  pendingStart = searchKey(bucket, prefix, q);
}

/** True while a start is asked for this search; reading it twice (a remount) gives the same answer. */
export function wantsSearchStart(bucket: string, prefix: string, q: string): boolean {
  return pendingStart === searchKey(bucket, prefix, q);
}

/** The scan started: Back to the view later starts nothing. */
export function clearSearchStart(): void {
  pendingStart = null;
}
