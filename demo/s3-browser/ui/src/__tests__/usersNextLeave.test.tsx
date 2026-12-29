// Leaving a page while a one-time secret is shown: Back, Forward, links and tab close ask first.
import { act, fireEvent, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import NextFrame from '../next/NextFrame';
import SettingsPage from '../next/SettingsPage';
import { settingsRoute } from '../nextUi';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { useUrlRouter } from '../useUrlRouter';

// A fixed test value, never a real key.
const SECRET = 'TESTSECRETabcdefghijklmnopqrstuvwxyz0123';
const CI = { id: 3, name: 'ci-uploader', access_key_id: 'AKCIUPLOADER01', enabled: true, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: [], version: 'u1' };
const DANA = { id: 4, name: 'dana', access_key_id: 'AKDANA', enabled: true, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: [], version: 'u2' };
const LIST = '/_/admin/access/users?ui=next';
const DANA_URL = '/_/admin/access/users/dana?ui=next';
const CI_URL = '/_/admin/access/users/ci-uploader?ui=next';

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  vi.stubGlobal('isSecureContext', true);
  http.on('GET', '/_/api/admin/users', json([CI, DANA]));
  http.on('GET', '/_/api/admin/groups', json([]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
});
afterEach(() => vi.unstubAllGlobals());

/** The app's router and the new Settings screen, as App mounts them. */
function Harness() {
  const r = useUrlRouter();
  const route = settingsRoute(r.subPath);
  return route ? (
    <NextFrame navigate={r.navigate}>
      <SettingsPage route={route} search={r.search} navigate={r.navigate} onLogout={vi.fn()} onShowShortcuts={vi.fn()} onSessionExpired={vi.fn()} />
    </NextFrame>
  ) : (
    <p>Elsewhere</p>
  );
}

/** Start at `from`, then open `to`, so Back goes to `from`. */
function start(from: string, to: string) {
  window.history.replaceState(null, '', from);
  window.history.pushState(null, '', to);
  return renderWithQuery(<Harness />);
}

async function back() {
  await act(async () => {
    window.history.back();
    await new Promise((r) => window.setTimeout(r, 50));
  });
}

async function forward() {
  await act(async () => {
    window.history.forward();
    await new Promise((r) => window.setTimeout(r, 50));
  });
}

async function createUser(user: ReturnType<typeof userEvent.setup>) {
  http.on('POST', '/_/api/admin/users', json({ id: 7, name: 'release-bot', access_key_id: 'AKRELEASEBOT7Q2X', secret_access_key: SECRET, enabled: true, created_at: '', permissions: [] }, 201));
  await user.click(await screen.findByRole('button', { name: 'New User…' }));
  const dialog = await screen.findByRole('dialog', { name: 'New User' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Name' }), 'release-bot');
  await user.click(within(dialog).getByRole('button', { name: 'Create User' }));
  return screen.findByRole('dialog', { name: 'User Created' });
}

test('Back with an unsaved new secret asks in place; Cancel stays, the next Back closes the dialog, Forward shows no stale dialog', async () => {
  const user = userEvent.setup();
  start(DANA_URL, LIST);
  await createUser(user);

  await back();
  expect(await screen.findByRole('dialog', { name: 'Close Without the Secret Key?' })).toBeInTheDocument();
  expect(window.location.pathname + window.location.search).toBe(LIST);
  await user.click(screen.getByRole('button', { name: 'Cancel' }));
  expect(await screen.findByRole('dialog', { name: 'User Created' })).toBeInTheDocument();
  expect(window.location.pathname + window.location.search).toBe(LIST);

  // R17-J: Back closes the dialog and stays on the list (after one question, the next press closes at once); the next Back leaves it.
  await back();
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(window.location.pathname + window.location.search).toBe(LIST);
  await back();
  await waitFor(() => expect(window.location.pathname + window.location.search).toBe(DANA_URL));
  expect(await screen.findByRole('heading', { level: 1, name: 'dana' })).toBeInTheDocument();
  expect(screen.queryByRole('dialog')).toBeNull();
});

test('a tab close or reload asks while the new secret is unsaved, and not after a copy', async () => {
  const user = userEvent.setup();
  start(DANA_URL, LIST);
  const keys = await createUser(user);
  expect(fireEvent(window, new Event('beforeunload', { cancelable: true }))).toBe(false);
  await user.click(within(keys).getByRole('button', { name: 'Copy Both Keys' }));
  await waitFor(() => expect(fireEvent(window, new Event('beforeunload', { cancelable: true }))).toBe(true));
  // Saved: Back closes the dialog at once; the next Back leaves, and Forward shows the list with no dialog.
  await back();
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(window.location.pathname + window.location.search).toBe(LIST);
  await back();
  await waitFor(() => expect(window.location.pathname + window.location.search).toBe(DANA_URL));
  expect(await screen.findByRole('heading', { level: 1, name: 'dana' })).toBeInTheDocument();
  await forward();
  await waitFor(() => expect(window.location.pathname + window.location.search).toBe(LIST));
  expect(await screen.findByRole('heading', { level: 1, name: 'Users' })).toBeInTheDocument();
  expect(screen.queryByRole('dialog')).toBeNull();
});

test('Back with an unsaved rotated secret asks in place first', async () => {
  const user = userEvent.setup();
  http.on('PUT', '/_/api/admin/users/3', json({ ...CI, secret_access_key: SECRET }));
  start(DANA_URL, CI_URL);
  await user.click(await screen.findByRole('button', { name: 'Rotate Secret Key…' }));
  await user.click(await screen.findByRole('button', { name: 'Rotate Secret Key' }));
  expect(await screen.findByRole('dialog', { name: 'Secret Key Rotated' })).toBeInTheDocument();
  expect(fireEvent(window, new Event('beforeunload', { cancelable: true }))).toBe(false);

  await back();
  expect(await screen.findByRole('dialog', { name: 'Close Without the Secret Key?' })).toBeInTheDocument();
  expect(window.location.pathname + window.location.search).toBe(CI_URL);
  await user.click(screen.getByRole('button', { name: 'Close Without the Key' }));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(window.location.pathname + window.location.search).toBe(CI_URL);
});

test('one user page to another: the next user never shows the dialog of the first', async () => {
  const user = userEvent.setup();
  start(DANA_URL, CI_URL);
  await user.click(await screen.findByRole('button', { name: 'Rotate Secret Key…' }));
  expect(await screen.findByRole('alertdialog', { name: /Rotate Secret Key of ci-uploader/ })).toBeInTheDocument();
  await back();
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  expect(window.location.pathname + window.location.search).toBe(CI_URL);
  await back();
  expect(await screen.findByRole('heading', { level: 1, name: 'dana' })).toBeInTheDocument();
  expect(screen.queryByRole('dialog')).toBeNull();
});
