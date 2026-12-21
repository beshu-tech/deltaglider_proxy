import { describe, expect, test } from 'vitest';
import type { SearchResponse } from '../adminApi';
import {
  IDLE,
  MAX_SHOWN,
  folderOf,
  nextAnnouncement,
  parseSearchView,
  recallSearch,
  rememberSearch,
  requestSearchStart,
  searchCaption,
  searchPlaceholder,
  searchReducer,
  searchScope,
  sortedMatches,
  wantsSearchStart,
  clearSearchStart,
  withSearchView,
  type SearchState,
} from '../next/searchView';

const page = (keys: string[], over: Partial<SearchResponse> = {}): SearchResponse => ({
  matches: keys.map((key) => ({ key, size: 1, last_modified: '2026-12-01T10:00:00.000Z' })),
  scanned: 1000,
  cursor: 'c1',
  complete: false,
  ...over,
});
const run = (...events: Parameters<typeof searchReducer>[1][]) => events.reduce(searchReducer, IDLE);

describe('the URL of the search view', () => {
  test('round-trips the text and keeps the other parameters', () => {
    const url = withSearchView('/_/browse/releases/v1/?ui=next&sort=size-desc', 'linux arm');
    expect(parseSearchView(url.split('?')[1])).toEqual({ open: true, q: 'linux arm' });
    expect(url).toContain('ui=next');
    expect(url).toContain('sort=size-desc');
    expect(parseSearchView(withSearchView('/_/browse/r/?ui=next', '').split('?')[1])).toEqual({ open: true, q: '' });
    expect(parseSearchView(withSearchView(url, null).split('?')[1])).toEqual({ open: false, q: '' });
    expect(parseSearchView('?ui=next&q=x')).toEqual({ open: false, q: '' });
  });

  test('the scope and the folder of a key', () => {
    expect(searchScope('releases', 'v1/')).toBe('in releases/v1/, including subfolders');
    expect(searchScope('releases', '')).toBe('in releases/, including subfolders');
    expect(folderOf('v1/a/b.txt')).toBe('v1/a/');
    expect(folderOf('b.txt')).toBe('');
  });
});

describe('the state of a scan', () => {
  test('pages add up until the last one; an empty truncated page is not the end', () => {
    let s = run({ type: 'start' }, { type: 'page', page: page([]) });
    expect(s.status).toBe('running');
    expect(searchPlaceholder(s, 'x', 'in r/')?.title).toBe('Searching…');
    s = searchReducer(s, { type: 'page', page: page(['a/x1']) });
    s = searchReducer(s, { type: 'page', page: page(['b/x2'], { cursor: null, complete: true, scanned: 5 }) });
    expect(s).toMatchObject({ status: 'complete', scanned: 2005, cursor: null });
    expect(s.matches.map((m) => m.key)).toEqual(['a/x1', 'b/x2']);
    expect(searchCaption(s)).toBe('2 matches in 2,005 objects');
  });

  test('“No Results Found” only for a complete scan', () => {
    const scope = 'in releases/, including subfolders';
    const states: Array<[SearchState, string | undefined]> = [
      [IDLE, 'Search Objects'],
      [run({ type: 'start' }), 'Searching…'],
      [run({ type: 'start' }, { type: 'page', page: page([]) }, { type: 'stop' }), 'No Match Yet'],
      [run({ type: 'start' }, { type: 'page', page: page([], { complete: true, cursor: null }) }), 'No Results Found'],
      [run({ type: 'start' }, { type: 'fail', error: 'down' }), undefined],
    ];
    for (const [s, title] of states) expect(searchPlaceholder(s, 'x', scope)?.title).toBe(title);
    const stopped = states[2][0];
    expect(searchCaption(stopped)).toBe('Partial: stopped after 1,000 objects, 0 matches');
    expect(searchPlaceholder(states[3][0], 'x', scope)?.text).toBe('No object in releases/, including subfolders holds “x”');
  });

  test('an idle view of a link names the text that Enter searches for; an empty field asks for a text', () => {
    const scope = 'in releases/, including subfolders';
    expect(searchPlaceholder(IDLE, 'build', scope)?.text).toBe('Press Enter to search in releases/, including subfolders for “build”');
    expect(searchPlaceholder(IDLE, '', scope)?.text).toBe('Type part of a name and press Enter to search in releases/, including subfolders');
  });

  test('Stop keeps the cursor; a late page is dropped; Retry and Continue resume from the cursor', () => {
    let s = run({ type: 'start' }, { type: 'page', page: page(['a'], { cursor: 'c1' }) }, { type: 'stop' });
    expect(s).toMatchObject({ status: 'stopped', cursor: 'c1' });
    s = searchReducer(s, { type: 'page', page: page(['late'], { cursor: 'c2' }) });
    expect(s).toMatchObject({ status: 'stopped', cursor: 'c1' });
    expect(s.matches).toHaveLength(1);
    s = searchReducer(s, { type: 'resume' });
    expect(s).toMatchObject({ status: 'running', cursor: 'c1' });
    s = searchReducer(s, { type: 'fail', error: 'The proxy is not reachable' });
    expect(s).toMatchObject({ status: 'failed', cursor: 'c1', error: 'The proxy is not reachable' });
    expect(searchCaption(s)).toMatch(/^Partial: stopped after 1,000 objects/);
    s = searchReducer(s, { type: 'resume' });
    expect(s).toMatchObject({ status: 'running', cursor: 'c1', error: null });
    expect(searchReducer(IDLE, { type: 'resume' })).toBe(IDLE);
  });

  test('the scan stops at the match limit and says how to narrow it', () => {
    const many = Array.from({ length: 600 }, (_, i) => `k${i}`);
    let s = run({ type: 'start' });
    while (s.status === 'running') s = searchReducer(s, { type: 'page', page: page(many) });
    expect(s).toMatchObject({ status: 'stopped', limited: true });
    expect(s.matches).toHaveLength(MAX_SHOWN);
    expect(searchCaption(s)).toContain('Use a longer text to narrow the search');
  });
});

describe('the live announcement', () => {
  test('a new status at once, the counts of a running scan at most every 3 s', () => {
    const running = run({ type: 'start' }, { type: 'page', page: page(['a']) });
    expect(nextAnnouncement(running, null, 0)).toBe('Searching');
    expect(nextAnnouncement(running, { status: 'running', at: 0 }, 2999)).toBeNull();
    expect(nextAnnouncement(running, { status: 'running', at: 0 }, 3000)).toBe('Searching… 1,000 objects scanned, 1 match');
    const done = searchReducer(running, { type: 'page', page: page([], { complete: true, cursor: null, scanned: 0 }) });
    expect(nextAnnouncement(done, { status: 'running', at: 2999 }, 3000)).toBe('Search complete: 1 match in 1,000 objects');
    expect(nextAnnouncement(done, { status: 'complete', at: 3000 }, 9000)).toBeNull();
    expect(nextAnnouncement(IDLE, null, 0)).toBeNull();
  });
});

describe('the memory of a page load', () => {
  test('a running scan comes back stopped, and a start holds until the scan clears it', () => {
    const running = run({ type: 'start' }, { type: 'page', page: page(['a']) });
    rememberSearch('r', 'v1/', 'x', running);
    expect(recallSearch('r', 'v1/', 'x')).toMatchObject({ status: 'stopped', cursor: 'c1' });
    expect(recallSearch('r', 'v1/', 'y')).toBeNull();
    expect(wantsSearchStart('r', '', 'x')).toBe(false);
    requestSearchStart('r', '', 'x');
    expect(wantsSearchStart('r', 'v1/', 'x')).toBe(false);
    expect(wantsSearchStart('r', '', 'x')).toBe(true);
    expect(wantsSearchStart('r', '', 'x')).toBe(true);
    clearSearchStart();
    expect(wantsSearchStart('r', '', 'x')).toBe(false);
  });
});

test('matches sort like the folder list: numbers by value (R2-35)', () => {
  const keys = ['v/1.610.0/a.zip', 'v/1.62.0/a.zip', 'v/1.9.0/a.zip'];
  expect(sortedMatches(page(keys).matches).map((m) => m.key)).toEqual(['v/1.9.0/a.zip', 'v/1.62.0/a.zip', 'v/1.610.0/a.zip']);
  expect(page(keys).matches.map((m) => m.key)).toEqual(keys);
});
