// Search Bucket… on the new interface: started only by the user, never "No Results Found" before the end.
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, expect, test, vi } from 'vitest';
import type { SearchResponse } from '../adminApi';
import { invalidateListBucketsCache } from '../s3client';
import { queryClient } from '../queries/client';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch, type RecordedRequest } from '../test/fetchMock';
import { DELETER, showObjects } from '../test/objectsPage';

const SEARCH = '/_/api/admin/objects/search';
let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  localStorage.clear();
  queryClient.clear();
  invalidateListBucketsCache();
  http = mockFetch();
  mockBucketList(http, ['releases']);
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
});

const reply = (keys: string[], over: Partial<SearchResponse> = {}): SearchResponse => ({
  matches: keys.map((key) => ({ key, size: 2048, last_modified: '2026-12-01T10:00:00.000Z' })),
  scanned: 20000,
  cursor: 'c1',
  complete: false,
  ...over,
});
const param = (req: RecordedRequest, name: string) => new URLSearchParams(req.path.split('?')[1]).get(name);

/** The answers of the search route, in order; the last one repeats. */
function answers(...list: Array<SearchResponse | Response | (() => Promise<Response>)>) {
  let i = 0;
  http.on('GET', SEARCH, () => {
    const a = list[Math.min(i++, list.length - 1)];
    return typeof a === 'function' ? a() : a instanceof Response ? a.clone() : json(a);
  });
}

function show(search: string, navigate = vi.fn()) {
  showObjects(DELETER, { s3: { prefix: 'v1/' }, props: { search, navigate } });
  return navigate;
}

test('a reload restores the text but sends nothing until the user presses Enter', async () => {
  answers(reply(['v1/a/linux.tar'], { complete: true, cursor: null }));
  show('?ui=next&view=search&find=linux');
  const field = await screen.findByRole('searchbox', { name: 'Search objects in releases/v1/, including subfolders' });
  expect(field).toHaveValue('linux');
  expect(field).toHaveFocus();
  expect(screen.getByRole('heading', { name: 'Search Objects' })).toBeInTheDocument();
  expect(http.callsTo('GET', SEARCH)).toHaveLength(0);
  await userEvent.setup().keyboard('{Enter}');
  expect(await screen.findByRole('link', { name: 'v1/a/linux.tar' })).toBeInTheDocument();
  expect(http.callsTo('GET', SEARCH)).toHaveLength(1);
});

test('Enter scans through empty truncated answers to the end; a result opens the object in its folder', async () => {
  answers(reply([]), reply([], { cursor: 'c2' }), reply(['v1/b/Linux-arm.tar'], { complete: true, cursor: null, scanned: 12 }));
  show('?ui=next&view=search&find=linux');
  await userEvent.setup().type(await screen.findByRole('searchbox'), '{Enter}');
  const link = await screen.findByRole('link', { name: 'v1/b/Linux-arm.tar' });
  expect(link.getAttribute('href')).toBe('/_/browse/releases/v1/b/?object=v1%2Fb%2FLinux-arm.tar&ui=next');
  const calls = http.callsTo('GET', SEARCH);
  expect(calls.map((c) => param(c, 'cursor'))).toEqual([null, 'c1', 'c2']);
  expect(calls.map((c) => [param(c, 'bucket'), param(c, 'prefix'), param(c, 'q')])).toEqual(Array(3).fill(['releases', 'v1/', 'linux']));
  expect(screen.getByText('1 match in 40,012 objects')).toBeInTheDocument();
  expect(screen.queryByText('No Results Found')).toBeNull();
  await waitFor(() => expect(screen.getAllByRole('status').map((s) => s.textContent)).toContain('Search complete: 1 match in 40,012 objects'));
});

test('“No Results Found” only when the scan is complete', async () => {
  answers(reply([]), reply([], { complete: true, cursor: null }));
  show('?ui=next&view=search&find=zzz');
  await userEvent.setup().type(await screen.findByRole('searchbox'), '{Enter}');
  expect(await screen.findByRole('heading', { name: 'No Results Found' })).toBeInTheDocument();
  expect(screen.getByText('No object in releases/v1/, including subfolders holds “zzz”')).toBeInTheDocument();
});

test('Stop ends the scan as partial, focus goes to the field, and Continue resumes from the last cursor', async () => {
  let release: (r: Response) => void = () => undefined;
  answers(reply([], { cursor: 'c1' }), () => new Promise<Response>((r) => (release = r)), reply(['v1/x'], { complete: true, cursor: null }));
  show('?ui=next&view=search&find=x');
  const user = userEvent.setup();
  await user.type(await screen.findByRole('searchbox'), '{Enter}');
  const stop = await screen.findByRole('button', { name: 'Stop' });
  await waitFor(() => expect(http.callsTo('GET', SEARCH)).toHaveLength(2));
  await user.click(stop);
  expect(await screen.findByRole('heading', { name: 'No Match Yet' })).toBeInTheDocument();
  expect(screen.getByText(/^Partial: stopped after 20,000 objects/)).toBeInTheDocument();
  expect(screen.getByRole('searchbox')).toHaveFocus();
  expect(http.callsTo('GET', SEARCH)[1].signal?.aborted).toBe(true);
  release(json(reply(['v1/late'])));
  await user.click(screen.getByRole('button', { name: 'Continue' }));
  expect(await screen.findByRole('link', { name: 'v1/x' })).toBeInTheDocument();
  expect(screen.queryByRole('link', { name: 'v1/late' })).toBeNull();
  expect(http.callsTo('GET', SEARCH).map((c) => param(c, 'cursor'))).toEqual([null, 'c1', 'c1']);
});

test('a refused or failed request says so, keeps what was found, and Retry resumes from the last cursor', async () => {
  answers(reply(['v1/a1'], { cursor: 'c1' }), json({ error: 'forbidden', message: 'AccessDenied: dana may not list releases/v1/' }, 403), reply(['v1/a2'], { complete: true, cursor: null }));
  show('?ui=next&view=search&find=a');
  const user = userEvent.setup();
  await user.type(await screen.findByRole('searchbox'), '{Enter}');
  expect(await screen.findByRole('heading', { name: 'The Search Stopped' })).toBeInTheDocument();
  expect(screen.getByRole('link', { name: 'v1/a1' })).toBeInTheDocument();
  expect(screen.queryByText('No Results Found')).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Retry' }));
  expect(await screen.findByRole('link', { name: 'v1/a2' })).toBeInTheDocument();
  expect(http.callsTo('GET', SEARCH).map((c) => param(c, 'cursor'))).toEqual([null, 'c1', 'c1']);
});

test('a new text goes into the URL; Esc closes the view', async () => {
  const navigate = show('?ui=next&view=search&find=old');
  const user = userEvent.setup();
  const field = await screen.findByRole('searchbox');
  await user.clear(field);
  await user.type(field, 'new{Enter}');
  expect(navigate).toHaveBeenLastCalledWith('/_/browse/releases/v1/?ui=next&view=search&find=new');
  await user.keyboard('{Escape}');
  expect(navigate).toHaveBeenLastCalledWith('/_/browse/releases/v1/?ui=next');
});

test('the Folder Menu opens Search Bucket… on the folder; the view keeps the listing out', async () => {
  const navigate = show('?ui=next');
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'Folder Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Search Bucket…' }));
  expect(navigate).toHaveBeenLastCalledWith('/_/browse/releases/v1/?ui=next&view=search');
});

test('the search view replaces the folder listing and its filter', async () => {
  show('?ui=next&view=search');
  const view = await screen.findByRole('region', { name: 'Search Bucket' });
  expect(within(view).getByRole('button', { name: 'Search' })).toBeDisabled();
  expect(screen.queryByRole('table')).toBeNull();
  expect(screen.queryByRole('searchbox', { name: 'Filter objects in this folder' })).toBeNull();
});

test('a session that runs two searches already waits and retries from the same cursor', async () => {
  const busy = new Response(JSON.stringify({ error: 'too_many_requests', message: 'this session already runs 2 searches' }), {
    status: 429,
    headers: { 'content-type': 'application/json', 'retry-after': '1' },
  });
  answers(reply([], { cursor: 'c1' }), busy, reply(['v1/x'], { complete: true, cursor: null }));
  show('?ui=next&view=search&find=x');
  await userEvent.setup().type(await screen.findByRole('searchbox'), '{Enter}');
  expect(await screen.findByText(/Waiting: this session runs two searches already/)).toBeInTheDocument();
  expect(screen.queryByRole('heading', { name: 'The Search Stopped' })).toBeNull();
  expect(await screen.findByRole('link', { name: 'v1/x' })).toBeInTheDocument();
  expect(http.callsTo('GET', SEARCH).map((c) => param(c, 'cursor'))).toEqual([null, 'c1', 'c1']);
});

test('every search landmark has its own name (R1-37)', async () => {
  answers(reply([], { complete: true, cursor: null }));
  show('?ui=next&view=search');
  await screen.findByRole('searchbox', { name: /Search objects/ });
  const names = screen.getAllByRole('search').map((s) => s.getAttribute('aria-label'));
  expect(names.every(Boolean)).toBe(true);
  expect(new Set(names).size).toBe(names.length);
});

test('keys typed right after "/" all reach the folder filter (R1-38)', async () => {
  const setSearchQuery = vi.fn();
  showObjects(DELETER, { s3: { prefix: 'v1/', setSearchQuery } });
  await screen.findByRole('main');
  await userEvent.setup({ delay: null }).keyboard('/zzz');
  expect(setSearchQuery).toHaveBeenCalledTimes(3);
});

test('at phone width a long path wraps whole and the time sits under it', async () => {
  const before = window.innerWidth;
  const key = 'builds/build-1.0.1-linux-amd64-release-candidate.zip';
  try {
    Object.defineProperty(window, 'innerWidth', { configurable: true, value: 390 });
    answers(reply([key], { complete: true, cursor: null }));
    show('?ui=next&view=search&find=build');
    await userEvent.setup().type(await screen.findByRole('searchbox'), '{Enter}');
    const link = await screen.findByRole('link', { name: key });
    expect(link.querySelector('[data-truncate]')).toBeNull();
    expect(link.textContent).toBe(key);
    expect(screen.queryByRole('columnheader', { name: 'Modified' })).toBeNull();
    expect(link.closest('td')?.textContent).toContain('ago');
  } finally {
    Object.defineProperty(window, 'innerWidth', { configurable: true, value: before });
  }
});
