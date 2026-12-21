// R10-11: the user that this session signs in as cannot be disabled or deleted; the controls are off and say why, in both interfaces.
import type { QueryClient } from '@tanstack/react-query';
import { act, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import UsersPanel from '../components/UsersPanel';
import { ToastProvider } from '../kit/Toast';
import { NavigationContext } from '../NavigationContext';
import { UserDetail, UsersList, UsersSelectionBar } from '../next/UsersPage';
import { WHOAMI_KEY } from '../queries/config';
import { OWN_USER_REASON } from '../signedInUser';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const user = (id: number, name: string) => ({ id, name, access_key_id: `AK${id}`, enabled: true, created_at: '', permissions: [], group_ids: [] });
const DANA = user(1, 'dana');
const EVE = user(2, 'eve');
const WHO = { mode: 'iam', auth_method: 'iam', user: { name: 'dana', access_key_id: 'AK1', is_admin: true } };
const navigate = vi.fn();

beforeEach(() => {
  const http = mockFetch();
  mockBucketList(http);
  http.on('GET', '/_/api/admin/users', json([DANA, EVE]));
  http.on('GET', '/_/api/admin/groups', json([]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
});
afterEach(() => vi.unstubAllGlobals());

const inNext = (ui: React.ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={navigate}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );
// The test client collects a query at once when no component reads it; App's observer keeps it in the app.
const signedIn = (client: QueryClient) =>
  act(async () => {
    client.setQueryDefaults(WHOAMI_KEY, { gcTime: Infinity });
    client.setQueryData(WHOAMI_KEY, WHO);
  });

test('next detail page: Enabled and Delete User are off with the reason, for your own user only', async () => {
  const { client, unmount } = inNext(<UserDetail name="dana" navigate={navigate} onSessionExpired={vi.fn()} />);
  await signedIn(client);
  const enabled = await screen.findByRole('switch', { name: /Enabled/ });
  expect(enabled).toBeDisabled();
  expect(screen.getAllByText(OWN_USER_REASON.disable).length).toBeGreaterThan(0);
  const del = screen.getByRole('button', { name: /Delete User…/ });
  expect(del).toBeDisabled();
  expect(del).toHaveTextContent(OWN_USER_REASON.delete);
  unmount();
  const other = inNext(<UserDetail name="eve" navigate={navigate} onSessionExpired={vi.fn()} />);
  await signedIn(other.client);
  expect(await screen.findByRole('switch', { name: /Enabled/ })).toBeEnabled();
  expect(screen.getByRole('button', { name: 'Delete User…' })).toBeEnabled();
});

test('next list: the row menu of your own user shows Disable and Delete User… off with the reason', async () => {
  const u = userEvent.setup();
  const { client } = inNext(<UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />);
  await signedIn(client);
  await u.click(await screen.findByRole('button', { name: 'dana Menu' }));
  const menu = await screen.findByRole('menu');
  expect(within(menu).getByRole('menuitem', { name: /^Disable/ })).toHaveAttribute('aria-disabled', 'true');
  expect(within(menu).getByRole('menuitem', { name: /^Delete User…/ })).toHaveAttribute('aria-disabled', 'true');
  expect(menu).toHaveTextContent(OWN_USER_REASON.delete);
});

test('next selection bar: Disable is off with the reason while your own user is chosen', async () => {
  const { client } = inNext(<UsersSelectionBar selected={new Set([1, 2])} onSelectedChange={vi.fn()} onSessionExpired={vi.fn()} />);
  await signedIn(client);
  const bar = await screen.findByRole('toolbar', { name: 'Actions for Selection' });
  expect(within(bar).getByRole('button', { name: /Disable/ })).toBeDisabled();
});

test('classic form: the Enabled switch and Delete user are off with the reason', async () => {
  function Host() {
    const [search, setSearch] = useState('?user=1');
    return (
      <NavigationContext.Provider value={{ subPath: 'access/users', navigate: (url) => setSearch(url.includes('?') ? url.slice(url.indexOf('?')) : '') }}>
        <UsersPanel search={search} />
      </NavigationContext.Provider>
    );
  }
  const { client } = renderWithQuery(<Host />);
  await signedIn(client);
  await screen.findByDisplayValue('dana');
  expect(await screen.findByRole('switch', { name: 'Enabled' })).toBeDisabled();
  expect(screen.getByRole('button', { name: 'Delete user' })).toBeDisabled();
  expect(screen.getAllByText(OWN_USER_REASON.delete).length).toBeGreaterThan(0);
});
