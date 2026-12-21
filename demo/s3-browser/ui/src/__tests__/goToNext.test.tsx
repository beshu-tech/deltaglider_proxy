// Go To… on the new interface: Ctrl+K or the main menu, a combobox over buckets, settings pages and recents.
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, expect, test, vi } from 'vitest';
import type { WhoamiResponse } from '../adminApi';
import NextFrame from '../next/NextFrame';
import SettingsPage from '../next/SettingsPage';
import ShortcutsDialog from '../next/ShortcutsDialog';
import { invalidateListBucketsCache } from '../s3client';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { DELETER, NO_LIST_DELETER, showObjects } from '../test/objectsPage';
import { renderWithQuery } from '../test/render';
import { queryClient } from '../queries/client';
import { clearSearchStart, wantsSearchStart } from '../next/searchView';

const ADMIN: WhoamiResponse = { mode: 'iam', user: { ...DELETER.user!, is_admin: true } };
let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  localStorage.clear();
  queryClient.clear();
  invalidateListBucketsCache();
  http = mockFetch();
  mockBucketList(http, ['releases', 'photos']);
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
});

const palette = () => screen.getByRole('dialog', { name: 'Go To' });

test('Ctrl+K opens Go To: a combobox and a listbox of buckets, the count read aloud; Enter opens the first match', async () => {
  const navigate = vi.fn();
  showObjects(DELETER, { props: { navigate } });
  const user = userEvent.setup();
  await screen.findByRole('table');
  await user.keyboard('{Control>}k{/Control}');
  const field = within(palette()).getByRole('combobox', { name: 'Go To' });
  expect(field).toHaveFocus();
  expect(field).toHaveAttribute('aria-expanded', 'true');
  const list = within(palette()).getByRole('listbox', { name: 'Go To' });
  expect(field.getAttribute('aria-controls')).toBe(list.id);
  expect(await within(list).findByRole('option', { name: 'photos' })).toBeInTheDocument();
  // A non-admin gets no settings pages.
  expect(within(list).queryByText('Settings')).toBeNull();
  await user.keyboard('pho');
  expect(within(palette()).getByRole('status')).toHaveTextContent('1 result');
  await waitFor(() => expect(field.getAttribute('aria-activedescendant')).toBe(within(list).getByRole('option', { name: 'photos' }).id));
  await user.keyboard('{Enter}');
  expect(navigate).toHaveBeenCalledWith('/_/browse/photos/?ui=next');
  await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Go To' })).toBeNull());
  // The place is now the first recent one, also while the bucket list of the second opening is still on its way.
  queryClient.clear();
  invalidateListBucketsCache();
  const slow = '<ListAllMyBucketsResult><Buckets><Bucket><Name>photos</Name><CreationDate>2026-01-01T00:00:00.000Z</CreationDate></Bucket></Buckets></ListAllMyBucketsResult>';
  http.on('GET', /^\/(\?|$)/, () => new Promise<Response>((r) => setTimeout(() => r(new Response(slow, { status: 200, headers: { 'content-type': 'application/xml' } })), 300)));
  await user.keyboard('{Control>}k{/Control}');
  const recent = await within(palette()).findByRole('group', { name: 'Recent' });
  expect(within(recent).getByRole('option', { name: 'photos' })).toBeInTheDocument();
});

test('a query with no match says so, and the live region says No results', async () => {
  showObjects(DELETER);
  const user = userEvent.setup();
  await screen.findByRole('table');
  await user.keyboard('{Control>}k{/Control}');
  await within(palette()).findByRole('option', { name: 'photos' });
  await user.keyboard('zzz');
  expect(within(palette()).getByRole('status')).toHaveTextContent('No results');
  expect(within(palette()).getByText('No bucket or page has “zzz” in its name')).toBeInTheDocument();
});

test('Esc closes Go To and focus returns to where it was; the main menu item opens it too', async () => {
  showObjects(DELETER);
  const user = userEvent.setup();
  await screen.findByRole('table');
  const menu = screen.getByRole('button', { name: 'Main Menu' });
  await user.click(menu);
  await user.click(screen.getByRole('menuitem', { name: 'Go To…' }));
  expect(palette()).toBeInTheDocument();
  await user.keyboard('{Escape}');
  await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Go To' })).toBeNull());
  await waitFor(() => expect(menu).toHaveFocus());
});

test('an admin goes to settings pages, and none of them opens the classic interface', async () => {
  const navigate = vi.fn();
  showObjects(ADMIN, { props: { navigate } });
  const user = userEvent.setup();
  await screen.findByRole('table');
  await user.keyboard('{Control>}k{/Control}');
  const settings = within(palette()).getByRole('group', { name: 'Settings' });
  for (const name of [/^Setup Wizard/, /^Compression Health/, /^Jobs/, /^Replication/, /^Buckets/, /^Groups/, /^Backends/]) {
    expect(within(settings).getByRole('option', { name })).toBeInTheDocument();
  }
  expect(within(settings).queryAllByRole('option', { name: /classic/i })).toEqual([]);
  await user.keyboard('backends{Enter}');
  expect(navigate).toHaveBeenCalledWith('/_/admin/storage/backends?ui=next');
});

test('another dialog keeps Ctrl+K: Go To does not open over it', async () => {
  renderWithQuery(
    <NextFrame navigate={vi.fn()}>
      <ShortcutsDialog screen="objects" canAdmin onClose={vi.fn()} />
    </NextFrame>,
  );
  const user = userEvent.setup();
  await user.keyboard('{Control>}k{/Control}');
  expect(screen.queryByRole('dialog', { name: 'Go To' })).toBeNull();
});

test('the shortcuts dialog lists Go To first', () => {
  renderWithQuery(<ShortcutsDialog screen="settings" canAdmin onClose={vi.fn()} />);
  expect(document.querySelector('.kit-row__label')).toHaveTextContent('Go To…');
});

test('Settings: Ctrl+K and the main menu item open the same Go To', async () => {
  http.on('GET', '/_/api/admin/backends', json({ backends: [], default_backend: null }));
  const navigate = vi.fn();
  renderWithQuery(
    <NextFrame navigate={navigate} canAdmin>
      <SettingsPage route={{ page: 'backends' }} navigate={navigate} onLogout={vi.fn()} onShowShortcuts={vi.fn()} onSessionExpired={vi.fn()} />
    </NextFrame>,
  );
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'Main Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Go To…' }));
  expect(within(palette()).getByRole('group', { name: 'Settings' })).toBeInTheDocument();
  await user.keyboard('{Escape}');
  await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Go To' })).toBeNull());
  await user.keyboard('{Control>}k{/Control}');
  expect(palette()).toBeInTheDocument();
});

const USER = { id: 4, name: 'ann', access_key_id: 'AKANN', enabled: true, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: [] };
const BACKENDS = { backends: [{ name: 'hot-store', backend_type: 'filesystem', path: '/data' }], default_backend: 'hot-store' };
const GROUP = { id: 2, name: 'release-team', description: '', permissions: [], member_ids: [], created_at: '' };
const adminCalls = () => http.calls.filter((c) => /^\/_\/api\/admin\/(users|groups|backends)$/.test(c.path.split('?')[0]));

test('an admin session finds users, groups and backends; they are asked for only when Go To opens', async () => {
  http.on('GET', '/_/api/admin/users', json([USER]));
  http.on('GET', '/_/api/admin/groups', json([GROUP]));
  http.on('GET', '/_/api/admin/backends', json(BACKENDS));
  http.on('GET', '/_/api/admin/usage', json({ buckets: [] }));
  const navigate = vi.fn();
  renderWithQuery(
    <NextFrame navigate={navigate} canAdmin adminSession>
      <p>Screen</p>
    </NextFrame>,
  );
  const user = userEvent.setup();
  await new Promise((r) => setTimeout(r, 50));
  expect(adminCalls()).toEqual([]);
  await user.keyboard('{Control>}k{/Control}');
  await user.keyboard('ann');
  const users = await within(palette()).findByRole('group', { name: 'Users' });
  expect(within(users).getByRole('option', { name: 'ann' })).toBeInTheDocument();
  await user.keyboard('{Enter}');
  expect(navigate).toHaveBeenCalledWith('/_/admin/access/users/ann?ui=next');
  await user.keyboard('{Control>}k{/Control}');
  await user.keyboard('hot');
  await within(palette()).findByRole('group', { name: 'Backends' });
  await user.keyboard('{Enter}');
  expect(navigate).toHaveBeenCalledWith('/_/admin/storage/backends/hot-store?ui=next');
  await user.keyboard('{Control>}k{/Control}');
  await user.keyboard('release-t');
  await within(palette()).findByRole('group', { name: 'Groups' });
  await user.keyboard('{Enter}');
  expect(navigate).toHaveBeenCalledWith('/_/admin/access/groups/release-team?ui=next');
});

test('a session that is not an administrator sends no users or backends request, and lists none', async () => {
  showObjects(DELETER);
  const user = userEvent.setup();
  await screen.findByRole('table');
  await user.keyboard('{Control>}k{/Control}');
  await within(palette()).findByRole('option', { name: 'photos' });
  await user.keyboard('a');
  await new Promise((r) => setTimeout(r, 50));
  expect(adminCalls()).toEqual([]);
  expect(within(palette()).queryByRole('group', { name: 'Users' })).toBeNull();
});

test('a refused users listing (403) shows Sign In to Settings, which opens the sign-in', async () => {
  http.on('GET', '/_/api/admin/users', json({ error: 'forbidden' }, 403));
  http.on('GET', '/_/api/admin/groups', json([GROUP]));
  http.on('GET', '/_/api/admin/backends', json(BACKENDS));
  const navigate = vi.fn();
  renderWithQuery(
    <NextFrame navigate={navigate} canAdmin adminSession>
      <p>Screen</p>
    </NextFrame>,
  );
  const user = userEvent.setup();
  await user.keyboard('{Control>}k{/Control}');
  const option = await within(palette()).findByRole('option', { name: 'Sign In to Settings' });
  await user.click(option);
  expect(navigate).toHaveBeenCalledWith('/_/admin/storage/backends?ui=next');
});

/** S3 ListObjectsV2 with a delimiter: the child folders of each prefix, after `delay` ms. */
function folders(bucket: string, tree: Record<string, string[]>, delay = 0) {
  http.on('GET', new RegExp(`^/${bucket}/?\\?`), (req) => {
    const prefix = new URLSearchParams(req.path.split('?')[1]).get('prefix') ?? '';
    const cps = (tree[prefix] ?? []).map((p) => `<CommonPrefixes><Prefix>${p}</Prefix></CommonPrefixes>`).join('');
    const body = `<ListBucketResult xmlns="http://s3.amazonaws.com/doc/2006-03-01/"><Name>${bucket}</Name><Prefix>${prefix}</Prefix><IsTruncated>false</IsTruncated>${cps}</ListBucketResult>`;
    return () => new Promise<Response>((r) => setTimeout(() => r(new Response(body, { status: 200, headers: { 'content-type': 'application/xml' } })), delay));
  });
}

test('a path completes its folders; Enter opens one, and it is recent next time', async () => {
  folders('releases', { '': ['docs/', 'dist/'], 'docs/': ['docs/v1/'] });
  const navigate = vi.fn();
  showObjects(DELETER, { props: { navigate } });
  const user = userEvent.setup();
  await screen.findByRole('table');
  await user.keyboard('{Control>}k{/Control}');
  await within(palette()).findByRole('option', { name: 'photos' });
  await user.keyboard('releases/');
  const group = await within(palette()).findByRole('group', { name: 'Folders' });
  await waitFor(() => expect(within(group).getAllByRole('option').map((o) => o.textContent)).toEqual(['releases/', 'releases/docs/', 'releases/dist/']));
  await user.keyboard('do');
  await waitFor(() => expect(within(group).getAllByRole('option').map((o) => o.textContent)).toEqual(['releases/docs/']));
  await user.keyboard('cs/');
  await waitFor(() => expect(within(palette()).getAllByRole('option').map((o) => o.textContent)).toEqual(['releases/docs/', 'releases/docs/v1/']));
  await user.keyboard('{ArrowDown}{Enter}');
  expect(navigate).toHaveBeenCalledWith('/_/browse/releases/docs/v1/?ui=next');
  await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Go To' })).toBeNull());
  await user.keyboard('{Control>}k{/Control}');
  const recent = within(palette()).getByRole('group', { name: 'Recent' });
  expect(within(recent).getByRole('option', { name: 'releases/docs/v1/' })).toBeInTheDocument();
});

test('a late listing of an older path never shows under a newer one', async () => {
  folders('releases', { '': ['slow-a/'] }, 300);
  folders('photos', { '': ['fast-b/'] });
  showObjects(DELETER);
  const user = userEvent.setup();
  await screen.findByRole('table');
  await user.keyboard('{Control>}k{/Control}');
  await within(palette()).findByRole('option', { name: 'photos' });
  await user.keyboard('releases/');
  await user.clear(within(palette()).getByRole('combobox', { name: 'Go To' }));
  await user.keyboard('photos/');
  await within(palette()).findByRole('option', { name: 'photos/fast-b/' });
  await new Promise((r) => setTimeout(r, 400));
  expect(within(palette()).queryByRole('option', { name: 'releases/slow-a/' })).toBeNull();
  expect(within(palette()).getAllByRole('option').map((o) => o.textContent)).toEqual(['photos/', 'photos/fast-b/']);
});

test('a path with no such child says so', async () => {
  folders('releases', { '': ['docs/'] });
  showObjects(DELETER);
  const user = userEvent.setup();
  await screen.findByRole('table');
  await user.keyboard('{Control>}k{/Control}');
  await within(palette()).findByRole('option', { name: 'photos' });
  await user.keyboard('releases/zz');
  expect(await within(palette()).findByText('No folder in “releases/” has a name that starts with “zz”')).toBeInTheDocument();
  expect(within(palette()).getByRole('status')).toHaveTextContent('No results');
});

test('on a bucket, Go To offers Search Bucket… for the folder; Enter there starts the search for the text', async () => {
  window.history.pushState({}, '', '/_/browse/releases/v1/?ui=next');
  try {
    clearSearchStart();
    const navigate = vi.fn();
    showObjects(DELETER, { s3: { prefix: 'v1/' }, props: { navigate } });
    const user = userEvent.setup();
    await screen.findByRole('table');
    await user.keyboard('{Control>}k{/Control}');
    const search = await within(palette()).findByRole('group', { name: 'Search' });
    expect(within(search).getByRole('option', { name: /^Search Bucket…/ })).toBeInTheDocument();
    await user.keyboard('linux');
    const option = within(within(palette()).getByRole('group', { name: 'Search' })).getByRole('option', { name: /^Search Bucket for “linux”/ });
    expect(option).toHaveTextContent('releases/v1/');
    // No bucket or page matches: the search is the first row, so Enter opens it.
    await waitFor(() => expect(within(palette()).getByRole('combobox').getAttribute('aria-activedescendant')).toBe(option.id));
    await user.keyboard('{Enter}');
    expect(navigate).toHaveBeenCalledWith('/_/browse/releases/v1/?ui=next&view=search&find=linux');
    expect(wantsSearchStart('releases', 'v1/', 'linux')).toBe(true);
  } finally {
    clearSearchStart();
    window.history.pushState({}, '', '/');
  }
});

test('an account that cannot list the folder gets no Search Bucket… in Go To and a reason in the Folder Menu', async () => {
  window.history.pushState({}, '', '/_/browse/releases/?ui=next');
  try {
    showObjects(NO_LIST_DELETER);
    const user = userEvent.setup();
    await user.click(await screen.findByRole('button', { name: 'Folder Menu' }));
    const item = await screen.findByRole('menuitem', { name: /Search Bucket/ });
    expect(item).toHaveAttribute('aria-disabled', 'true');
    expect(item).toHaveAccessibleDescription('This account cannot list here');
    await user.keyboard('{Escape}');
    await user.keyboard('{Control>}k{/Control}');
    await within(palette()).findByRole('option', { name: 'releases' });
    expect(within(palette()).queryByRole('group', { name: 'Search' })).toBeNull();
    expect(within(palette()).queryByText(/Search Bucket/)).toBeNull();
  } finally {
    window.history.pushState({}, '', '/');
  }
});
