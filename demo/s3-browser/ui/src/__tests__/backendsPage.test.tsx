import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { BackendDetail, BackendsList } from '../next/BackendsPage';
import { NextStorageConfirmHost } from '../next/StorageConfirmHost';
import { gone, json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const NONE = { mode: 'none', has_key: false, shim_active: false };
const AES = { mode: 'aes256-gcm-proxy', has_key: true, key_id: 'k1', shim_active: false };
const s3 = (name: string, encryption: { mode: string; has_key: boolean; shim_active: boolean; key_id?: string; opaque_etag?: boolean } = NONE) => ({
  name, backend_type: 's3', path: null, endpoint: 'https://s3.example.com', region: 'eu-west-1',
  force_path_style: true, has_credentials: true, access_key_id: `${name}-key`, encryption,
});
const BACKENDS = {
  backends: [
    { ...s3('main', AES), health: { status: 'healthy', detail: null, probed_at: 1_700_000_000 } },
    { ...s3('aws-dr'), health: { status: 'unreachable', detail: 'connect timeout', probed_at: 1_700_000_000 } },
  ],
  default_backend: 'main',
};
const STORAGE = {
  backends: [
    { name: 'main', type: 's3', endpoint: 'https://s3.example.com', region: 'eu-west-1', force_path_style: true, access_key_id: 'main-key', secret_access_key: null },
    { name: 'aws-dr', type: 's3', endpoint: 'https://s3.example.com', region: 'eu-west-1', force_path_style: true, access_key_id: 'aws-dr-key', secret_access_key: null },
  ],
  default_backend: 'main',
};

let http: ReturnType<typeof mockFetch>;
const navigate = vi.fn();
beforeEach(() => {
  http = mockFetch();
  navigate.mockReset();
  http.on('GET', '/_/api/admin/backends', json(BACKENDS));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'releases', creation_date: null, backend_name: 'main' }, { name: 'logs', creation_date: null, backend_name: 'main' }] }));
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [] }));
});
afterEach(() => vi.unstubAllGlobals());

const screenOf = (ui: ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={navigate}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );

test('the list: one link for each backend with its type, buckets, encryption and reachability', async () => {
  screenOf(<BackendsList navigate={navigate} onSessionExpired={vi.fn()} />);
  const main = await screen.findByRole('link', { name: /^main/ });
  expect(main).toHaveAttribute('href', '/_/admin/storage/backends/main?ui=next');
  expect(main).toHaveTextContent('Default · S3-compatible · 2 buckets · encrypted with a proxy key');
  expect(main).toHaveTextContent('Reachable');
  expect(screen.getByRole('link', { name: /^aws-dr/ })).toHaveTextContent('Unreachable');
  expect(screen.getByRole('button', { name: 'Add Backend…' })).toBeEnabled();
});

test('Remove is off, with the reason, while buckets are stored on the backend', async () => {
  screenOf(<BackendDetail name="main" navigate={navigate} onSessionExpired={vi.fn()} />);
  const remove = await screen.findByRole('button', { name: 'Remove Backend…' });
  expect(remove).toBeDisabled();
  expect(remove).toHaveAccessibleDescription(/default backend/);
});

test('Remove of a backend that another admin removed: the sentence, the page closes and the row goes', async () => {
  const user = userEvent.setup();
  let backends = BACKENDS.backends;
  http.on('GET', '/_/api/admin/backends', () => json({ ...BACKENDS, backends }));
  http.on('DELETE', '/_/api/admin/backends/aws-dr', () => {
    backends = backends.filter((b) => b.name !== 'aws-dr');
    return gone('backend');
  });
  screenOf(<BackendDetail name="aws-dr" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Remove Backend…' }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Remove Backend' }));
  expect(await screen.findByText('This backend no longer exists.')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  expect(navigate).toHaveBeenCalledWith('/_/admin/storage/backends?ui=next', { replace: true });
  await waitFor(() => expect(http.callsTo('GET', '/_/api/admin/backends').length).toBeGreaterThan(1));
});

test('the Buckets row says a count or that none is stored, never both', async () => {
  screenOf(<BackendDetail name="aws-dr" navigate={navigate} onSessionExpired={vi.fn()} />);
  const none = await screen.findByRole('link', { name: /^Buckets/ });
  await waitFor(() => expect(none).toHaveTextContent('No bucket is stored here'));
  expect(none).not.toHaveTextContent(/\d/);
});

test('Default Backend: one validated write of default_backend, then Saved', async () => {
  const user = userEvent.setup();
  http.on('GET', '/_/api/admin/config/section/storage', () => new Response(JSON.stringify(STORAGE), { status: 200, headers: { 'content-type': 'application/json', etag: '"v3"' } }));
  http.on('POST', '/_/api/admin/config/section/storage/validate', json({ ok: true, warnings: [], requires_restart: false }));
  http.on('PUT', '/_/api/admin/config/section/storage', json({ ok: true, warnings: [], requires_restart: false }));
  screenOf(<BackendDetail name="aws-dr" navigate={navigate} onSessionExpired={vi.fn()} />);
  const sw = await screen.findByRole('switch', { name: /Default Backend/ });
  expect(sw).not.toBeChecked();
  await user.click(sw);
  expect(await screen.findByText('Saved')).toBeInTheDocument();
  const put = http.calls.find((c) => c.method === 'PUT');
  expect(put?.body).toEqual({ default_backend: 'aws-dr' });
  expect(put?.headers['if-match']).toBe('"v3"');
  expect(put?.headers['x-dgp-confirm-encryption-downgrade']).toBeUndefined();
});

test('Clear Legacy Key sends the id of the key as the key-removal confirmation', async () => {
  const user = userEvent.setup();
  const SECTION = '/_/api/admin/config/section/storage';
  http.on('GET', '/_/api/admin/backends', json({
    ...BACKENDS,
    backends: [{ ...BACKENDS.backends[0], encryption: { ...AES, shim_active: true, legacy_key_id: 'k0' } }, BACKENDS.backends[1]],
  }));
  http.on('GET', '/_/api/admin/backends/main/legacy-key-usage', json({
    backend: 'main', legacy_key_id: 'k0', buckets: [], objects_scanned: 1, objects_under_legacy_key: 0,
    references_scanned: 0, references_under_legacy_key: 0, examples: [], errors: [], complete: true, limit: 50000, safe_to_clear: true,
  }));
  http.on('GET', SECTION, () => new Response(JSON.stringify(STORAGE), { status: 200, headers: { 'content-type': 'application/json', etag: '"v1"' } }));
  http.on('PUT', SECTION, json({ ok: true, warnings: [], requires_restart: false }));
  screenOf(<BackendDetail name="main" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Check Usage' }));
  const clear = await screen.findByRole('button', { name: /Clear Legacy Key…/ });
  await waitFor(() => expect(clear).toBeEnabled());
  await user.click(clear);
  await screen.findByText(/cannot be read any more after this/);
  await user.click(screen.getByRole('button', { name: 'Clear Legacy Key' }));
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  expect(http.callsTo('PUT', SECTION)[0].headers['x-dgp-confirm-key-removal']).toBe('k0');
});

test('Default Backend: a refused write puts the switch back and says why, with no Retry', async () => {
  const user = userEvent.setup();
  http.on('GET', '/_/api/admin/config/section/storage', () => new Response(JSON.stringify(STORAGE), { status: 200, headers: { 'content-type': 'application/json', etag: '"v3"' } }));
  http.on('POST', '/_/api/admin/config/section/storage/validate', json({ ok: true, warnings: [], requires_restart: false }));
  http.on('PUT', '/_/api/admin/config/section/storage', json({ ok: false, error: 'aws-dr failed its connection probe — connect timeout (nothing was changed)' }, 400));
  screenOf(<BackendDetail name="aws-dr" navigate={navigate} onSessionExpired={vi.fn()} />);
  const sw = await screen.findByRole('switch', { name: /Default Backend/ });
  await user.click(sw);
  const toast = await screen.findByText(/failed its connection probe/);
  expect(toast).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
  expect(sw).not.toBeChecked();
});

const ROUTE_DOWN = { subject: 'route:default', token: 'route:default', kind: 'default_route', before: 'proxy AES' };
/** The validator refuses until the request confirms the downgrade of the default route. */
const refusesRouteDowngrade = () =>
  http.on('POST', '/_/api/admin/config/section/storage/validate', (req) => () =>
    req.headers['x-dgp-confirm-encryption-downgrade'] === 'route:default'
      ? json({ ok: true, warnings: [], requires_restart: false })
      : json({ ok: false, error: 'confirm with X-DGP-Confirm-Encryption-Downgrade: route:default', encryption_downgrades: [ROUTE_DOWN] }, 422));
const PLAINTEXT_ROW = /New objects in every bucket that no setting names will be stored without encryption/;

test('Default Backend: a change that makes writes plaintext is asked in the confirm host, then sends the confirmation', async () => {
  const user = userEvent.setup();
  http.on('GET', '/_/api/admin/config/section/storage', () => new Response(JSON.stringify(STORAGE), { status: 200, headers: { 'content-type': 'application/json', etag: '"v4"' } }));
  refusesRouteDowngrade();
  http.on('PUT', '/_/api/admin/config/section/storage', json({ ok: true, warnings: [], requires_restart: false }));
  screenOf(<><BackendDetail name="aws-dr" navigate={navigate} onSessionExpired={vi.fn()} /><NextStorageConfirmHost /></>);
  await user.click(await screen.findByRole('switch', { name: /Default Backend/ }));
  const ask = await screen.findByRole('alertdialog', { name: 'Apply the Change?' });
  expect(http.calls.some((c) => c.method === 'PUT')).toBe(false);
  await user.click(within(ask).getByRole('checkbox', { name: PLAINTEXT_ROW }));
  await user.click(within(ask).getByRole('button', { name: 'Apply Change' }));
  await waitFor(() => expect(http.calls.some((c) => c.method === 'PUT')).toBe(true));
  const put = http.calls.find((c) => c.method === 'PUT');
  expect(put?.headers['if-match']).toBe('"v4"');
  expect(put?.headers['x-dgp-confirm-encryption-downgrade']).toBe('route:default');
});

test('Default Backend: Cancel in the confirm host writes nothing and asks no second time', async () => {
  const user = userEvent.setup();
  http.on('GET', '/_/api/admin/config/section/storage', () => new Response(JSON.stringify(STORAGE), { status: 200, headers: { 'content-type': 'application/json', etag: '"v4"' } }));
  refusesRouteDowngrade();
  http.on('PUT', '/_/api/admin/config/section/storage', json({ ok: true, warnings: [], requires_restart: false }));
  screenOf(<><BackendDetail name="aws-dr" navigate={navigate} onSessionExpired={vi.fn()} /><NextStorageConfirmHost /></>);
  const sw = await screen.findByRole('switch', { name: /Default Backend/ });
  await user.click(sw);
  await user.click(within(await screen.findByRole('alertdialog', { name: 'Apply the Change?' })).getByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  // Give a second ask the time to open.
  await new Promise((r) => setTimeout(r, 50));
  expect(screen.queryByRole('alertdialog')).toBeNull();
  expect(http.calls.some((c) => c.method === 'PUT')).toBe(false);
  expect(http.callsTo('POST', '/_/api/admin/config/section/storage/validate')).toHaveLength(1);
  expect(sw).not.toBeChecked();
});

test('Default Backend: a default route row with no downgrade asks the storage host, not the plaintext question', async () => {
  const ALL = 'all@dd';
  const row = { class: 'default_route', subject: 'the default backend', token: 'route:default', covers: ['every unrouted bucket'], before: "'main'", after: "'aws-dr'", confirmed: false };
  const user = userEvent.setup();
  http.on('GET', '/_/api/admin/config/section/storage', () => new Response(JSON.stringify(STORAGE), { status: 200, headers: { 'content-type': 'application/json', etag: '"v5"' } }));
  http.on('POST', '/_/api/admin/config/section/storage/validate', (req) => () =>
    req.headers['x-dgp-confirm-storage-change'] === ALL
      ? json({ ok: true, warnings: [], requires_restart: false })
      : json({ ok: false, error: 'refused; send X-DGP-Confirm-Storage-Change: route:default', storage_changes: [row], storage_confirm_all: ALL }, 422));
  http.on('PUT', '/_/api/admin/config/section/storage', json({ ok: true, warnings: [], requires_restart: false }));
  screenOf(<><BackendDetail name="aws-dr" navigate={navigate} onSessionExpired={vi.fn()} /><NextStorageConfirmHost /></>);
  await user.click(await screen.findByRole('switch', { name: /Default Backend/ }));
  const ask = await screen.findByRole('alertdialog', { name: 'Apply the Change?' });
  expect(screen.queryByRole('alertdialog', { name: 'Make aws-dr the Default Backend?' })).toBeNull();
  await user.click(within(ask).getByRole('checkbox', { name: /default backend changes/ }));
  await user.click(within(ask).getByRole('button', { name: 'Apply Change' }));
  await waitFor(() => expect(http.calls.some((c) => c.method === 'PUT')).toBe(true));
  const put = http.calls.find((c) => c.method === 'PUT');
  expect(put?.headers['x-dgp-confirm-storage-change']).toBe(ALL);
  expect(put?.headers['x-dgp-confirm-encryption-downgrade']).toBeUndefined();
});

test('Default Backend: sends the If-Match version it read and shows a conflict on 409', async () => {
  const user = userEvent.setup();
  let reads = 0;
  http.on('GET', '/_/api/admin/config/section/storage', () => {
    reads += 1;
    return new Response(JSON.stringify(STORAGE), {
      status: 200,
      headers: { 'content-type': 'application/json', etag: `"v${reads}"` },
    });
  });
  refusesRouteDowngrade();
  http.on('PUT', '/_/api/admin/config/section/storage', json({ ok: false, error: 'config_conflict: storage changed', current_version: 'v2' }, 409));
  screenOf(<><BackendDetail name="aws-dr" navigate={navigate} onSessionExpired={vi.fn()} /><NextStorageConfirmHost /></>);
  const sw = await screen.findByRole('switch', { name: /Default Backend/ });
  await user.click(sw);
  const ask = await screen.findByRole('alertdialog', { name: 'Apply the Change?' });
  expect(reads).toBe(1);
  await user.click(within(ask).getByRole('checkbox', { name: PLAINTEXT_ROW }));
  await user.click(within(ask).getByRole('button', { name: 'Apply Change' }));
  await waitFor(() => expect(http.calls.some((c) => c.method === 'PUT')).toBe(true));
  expect(reads).toBe(1);
  const put = http.calls.find((c) => c.method === 'PUT');
  expect(put?.headers['if-match']).toBe('"v1"');
  expect(await screen.findByText(/This section changed in another tab or by another admin/)).toBeInTheDocument();
  expect(screen.queryByRole('alertdialog')).toBeNull();
  expect(sw).not.toBeChecked();
});

test('Edit Connection: the PUT keeps the stored secret, and a refusal shows in the dialog', async () => {
  const user = userEvent.setup();
  http.on('GET', '/_/api/admin/config/section/storage', () => new Response(JSON.stringify(STORAGE), { headers: { 'content-type': 'application/json', etag: '"v1"' } }));
  http.on('PUT', '/_/api/admin/config/section/storage', json({ ok: false, error: 'aws-dr failed its connection probe — credentials rejected (nothing was changed)' }, 400));
  screenOf(<BackendDetail name="aws-dr" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Edit Connection…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Connection of aws-dr' });
  const region = within(dialog).getByRole('textbox', { name: 'Region' });
  await user.clear(region);
  await user.type(region, 'eu-central-1');
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  expect(await within(dialog).findByRole('alert')).toHaveTextContent('credentials rejected');

  const put = http.calls.find((c) => c.method === 'PUT');
  expect(put?.headers['if-match']).toBe('"v1"');
  const body = put?.body as typeof STORAGE;
  const target = body.backends.find((b) => b.name === 'aws-dr');
  expect(target).toMatchObject({ region: 'eu-central-1', access_key_id: 'aws-dr-key' });
  expect(target).not.toHaveProperty('secret_access_key');
  expect(body.backends.find((b) => b.name === 'main')).toEqual(STORAGE.backends[0]);
});

test('Add Backend: the form-dialog style; Add Backend waits for a valid form; an error shows only after a field is touched', async () => {
  const user = userEvent.setup();
  http.on('POST', '/_/api/admin/backends', json({ success: true }));
  screenOf(<BackendsList navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Add Backend…' }));
  const dialog = screen.getByRole('dialog', { name: 'Add Backend' });
  const add = within(dialog).getByRole('button', { name: 'Add Backend' });
  const name = within(dialog).getByRole('textbox', { name: 'Name' });
  expect(name).toHaveFocus();
  expect(name).toBeRequired();
  expect(add).toBeDisabled();
  expect(name).not.toHaveAttribute('aria-invalid');

  await user.type(name, 'main');
  expect(name).toHaveAttribute('aria-invalid', 'true');
  expect(name).toHaveAccessibleDescription('A backend named “main” exists');
  await user.clear(name);
  await user.type(name, 'local-disk');
  const path = within(dialog).getByRole('textbox', { name: 'Data Directory' });
  expect(path).not.toHaveAttribute('aria-invalid');
  await user.type(path, 'data');
  expect(path).toHaveAttribute('aria-invalid', 'true');
  expect(add).toBeDisabled();
  await user.clear(path);
  await user.type(path, '/srv/data');
  expect(add).toBeEnabled();

  // The default is a switch row in its own group, like every other row of the dialog.
  const makeDefault = within(dialog).getByRole('switch', { name: /Default Backend/ });
  expect(makeDefault.closest('.kit-row')).not.toBeNull();
  expect(makeDefault).not.toBeChecked();

  // S3: the keys are needed, and nothing says so before the user types them.
  await user.click(within(dialog).getByRole('radio', { name: /S3-compatible/ }));
  expect(add).toBeDisabled();
  const keyId = within(dialog).getByRole('textbox', { name: 'Access Key ID' });
  expect(keyId).not.toHaveAttribute('aria-invalid');
  await user.type(keyId, 'AKNEW');
  await user.type(within(dialog).getByLabelText('Secret Access Key'), 'new-secret');
  expect(add).toBeEnabled();
  await user.click(add);
  await waitFor(() => expect(http.calls.some((c) => c.method === 'POST')).toBe(true));
  expect(http.calls.find((c) => c.method === 'POST')?.body).toMatchObject({ name: 'local-disk', type: 's3', access_key_id: 'AKNEW', secret_access_key: 'new-secret', set_default: false });
});

test('Edit Connection: focus starts on the first field, and Save waits for a valid connection', async () => {
  const user = userEvent.setup();
  http.on('GET', '/_/api/admin/config/section/storage', () => new Response(JSON.stringify(STORAGE), { headers: { 'content-type': 'application/json', etag: '"v1"' } }));
  screenOf(<BackendDetail name="aws-dr" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Edit Connection…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Connection of aws-dr' });
  expect(within(dialog).getByRole('textbox', { name: 'Endpoint' })).toHaveFocus();
  const save = within(dialog).getByRole('button', { name: 'Save' });
  expect(save).toBeEnabled();
  await user.clear(within(dialog).getByRole('textbox', { name: 'Region' }));
  expect(save).toBeDisabled();
  expect(within(dialog).getByRole('textbox', { name: 'Region' })).toHaveAccessibleDescription('Enter a region');
});

test('a page state that stands for the whole page has the one h1: not found, and a failed load', async () => {
  const { unmount } = screenOf(<BackendDetail name="gone" navigate={navigate} onSessionExpired={vi.fn()} />);
  expect(await screen.findByRole('heading', { level: 1, name: 'No Backend Named “gone”' })).toBeInTheDocument();
  unmount();
  http.on('GET', '/_/api/admin/backends', json({ error: 'boom' }, 500));
  screenOf(<BackendDetail name="main" navigate={navigate} onSessionExpired={vi.fn()} />);
  expect(await screen.findByRole('heading', { level: 1, name: 'Backends Cannot Be Loaded' }, { timeout: 5000 })).toBeInTheDocument();
});

test('the Encryption group says that ETags are the stored ones when the key block asks for it', async () => {
  http.on('GET', '/_/api/admin/backends', json({
    backends: [{ ...s3('main', { ...AES, opaque_etag: true }), health: { status: 'healthy', detail: null, probed_at: 1_700_000_000 } }],
    default_backend: 'main',
  }));
  screenOf(<BackendDetail name="main" navigate={navigate} onSessionExpired={vi.fn()} />);
  expect(await screen.findByText('The stored ETag, not the MD5 of the content')).toBeInTheDocument();
});

test('the Encryption group shows no ETag row for a key block without opaque_etag', async () => {
  screenOf(<BackendDetail name="main" navigate={navigate} onSessionExpired={vi.fn()} />);
  await screen.findByText('Key ID');
  expect(screen.queryByText('ETags')).toBeNull();
});

test('Test Connection keeps focus on its button while it runs (R3-23)', async () => {
  const user = userEvent.setup();
  let release: () => void = () => undefined;
  const gate = new Promise<void>((r) => (release = r));
  http.on('POST', '/_/api/admin/backends/aws-dr/probe', async () => {
    await gate;
    return json({ status: 'healthy', detail: null, probed_at: 1_700_000_001 });
  });
  screenOf(<BackendDetail name="aws-dr" navigate={navigate} onSessionExpired={vi.fn()} />);
  const button = await screen.findByRole('button', { name: 'Test Connection' });
  await user.click(button);
  const busy = await screen.findByRole('button', { name: 'Testing…' });
  expect(busy).toHaveFocus();
  release();
  await waitFor(() => expect(screen.getByRole('button', { name: 'Test Connection' })).toHaveFocus());
});
