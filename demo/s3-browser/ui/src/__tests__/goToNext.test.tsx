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
import { DELETER, showObjects } from '../test/objectsPage';
import { renderWithQuery } from '../test/render';
import { queryClient } from '../queries/client';

const ADMIN: WhoamiResponse = { mode: 'iam', user: { ...DELETER.user!, is_admin: true } };
let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  localStorage.clear();
  queryClient.clear();
  invalidateListBucketsCache();
  http = mockFetch();
  mockBucketList(http, ['releases', 'photos']);
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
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
  // The place is now the first recent one.
  await user.keyboard('{Control>}k{/Control}');
  const recent = within(palette()).getByRole('group', { name: 'Recent' });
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

test('an admin goes to settings pages; a classic page has the leave mark', async () => {
  const navigate = vi.fn();
  showObjects(ADMIN, { props: { navigate } });
  const user = userEvent.setup();
  await screen.findByRole('table');
  await user.keyboard('{Control>}k{/Control}');
  const settings = within(palette()).getByRole('group', { name: 'Settings' });
  expect(within(settings).getByRole('option', { name: /^Groups/ })).toHaveTextContent('opens the classic interface');
  expect(within(settings).getByRole('option', { name: /^Backends/ })).not.toHaveTextContent('opens the classic interface');
  await user.keyboard('backends{Enter}');
  expect(navigate).toHaveBeenCalledWith('/_/admin/storage/backends?ui=next');
});

test('another dialog keeps Ctrl+K: Go To does not open over it', async () => {
  renderWithQuery(
    <NextFrame navigate={vi.fn()}>
      <ShortcutsDialog screen="objects" onClose={vi.fn()} />
    </NextFrame>,
  );
  const user = userEvent.setup();
  await user.keyboard('{Control>}k{/Control}');
  expect(screen.queryByRole('dialog', { name: 'Go To' })).toBeNull();
});

test('the shortcuts dialog lists Go To first', () => {
  renderWithQuery(<ShortcutsDialog screen="settings" onClose={vi.fn()} />);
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
const adminCalls = () => http.calls.filter((c) => /^\/_\/api\/admin\/(users|backends)$/.test(c.path.split('?')[0]));

test('an admin session finds users and backends; they are asked for only when Go To opens', async () => {
  http.on('GET', '/_/api/admin/users', json([USER]));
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
