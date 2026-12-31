import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import GatedSettingsScreen from '../screens/GatedSettingsScreen';
import { AdminBanners } from '../next/AdminBanners';
import { SystemView } from '../next/SystemPage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const SECTION = '/_/api/admin/config/section/advanced';
let http: ReturnType<typeof mockFetch>;

const versioned = (body: unknown, etag = '"v1"') => () => new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json', etag } });
const limit = (bytes: number, source: string) => ({ bytes, source, detail: source === 'auto' ? 'auto: half of the spool budget' : 'set by DGP_MAX_OBJECT_SIZE' });
const config = (over: Record<string, unknown> = {}) =>
  json({
    iam_mode: 'gui',
    env_overrides: [],
    max_object_size: 5 * 1024 ** 3,
    request_timeout_secs: 300,
    max_concurrent_requests: 1024,
    max_multipart_uploads: 1000,
    config_sync_bucket: null,
    limits: { max_object_size: limit(5 * 1024 ** 3, 'auto'), spool_dir: '/var/spool/dgp', free_bytes: 20 * 1024 ** 3, warnings: ['The spool shares a disk with the data'] },
    ...over,
  });

beforeEach(() => {
  http = mockFetch();
  http.on('GET', SECTION, versioned({ listen_addr: '0.0.0.0:9000', log_level: 'deltaglider_proxy=debug,tower_http=debug' }));
  http.on('GET', '/_/api/admin/config', config());
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 5 * 1024 ** 3 }));
  http.on('GET', '/_/api/admin/encryption-witness', json(null));
  http.on('GET', '/_/api/admin/backends', json({ default_backend: 'local', backends: [] }));
  http.on('POST', `${SECTION}/validate`, json({ ok: true, warnings: [], requires_restart: false }));
  http.on('PUT', SECTION, json({ ok: true, warnings: [], requires_restart: false }));
});

const view = () =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <SystemView onSessionExpired={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );

test('a backend that does not answer is named in the Storage group, beside the disk status (UX r8 #6)', async () => {
  http.on('GET', '/_/api/admin/backends', json({ default_backend: 'minio', backends: [{ name: 'minio', backend_type: 's3', path: null, health: { status: 'unreachable', detail: 'no connection', probed_at: 1 }, encryption: { mode: 'none', has_key: false, shim_active: false } }] }));
  view();
  expect(await screen.findByText('Disk space is healthy')).toBeInTheDocument();
  expect(await screen.findByText('The backend “minio” does not answer.')).toBeInTheDocument();
  expect(screen.getByText('One does not answer')).toBeInTheDocument();
});

test('the page names every group of the classic System page', async () => {
  view();
  expect(await screen.findByRole('heading', { level: 1, name: 'System' })).toBeInTheDocument();
  for (const title of ['Storage', 'Space Limits', 'Listener and TLS', 'Caches and Threads', 'Request Limits', 'Logging', 'Config Database Sync', 'Configuration as YAML', 'Backup']) {
    expect(await screen.findByRole('heading', { name: title })).toBeInTheDocument();
  }
  // A single instance has no witness: its group is absent.
  expect(screen.queryByRole('heading', { name: 'Encryption Witness' })).toBeNull();
});

test('Space Limits show each value with its source, the spool directory and the warnings (#196)', async () => {
  view();
  expect(await screen.findByText('/var/spool/dgp')).toBeInTheDocument();
  expect(screen.getByText('The spool shares a disk with the data')).toBeInTheDocument();
  expect(screen.getAllByText(/^Automatic/).length).toBeGreaterThan(0);
});

test('Largest File: empty means Automatic, one field; the dry run runs first and the apply sends null with If-Match', async () => {
  http.on('GET', SECTION, versioned({ max_object_size: 2 * 1024 ** 3 }));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Change Largest File…' }));
  const dialog = await screen.findByRole('dialog', { name: /Largest File/ });
  const field = within(dialog).getByRole('textbox');
  expect(field).toHaveValue('2');
  expect(within(dialog).getAllByRole('textbox')).toHaveLength(1);
  await user.clear(field);
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  expect(http.callsTo('POST', `${SECTION}/validate`)[0].body).toEqual({ max_object_size: null });
  expect(http.callsTo('PUT', SECTION)).toHaveLength(0);
  const verb = (await within(dialog).findAllByRole('button')).find((b) => /Automatic|Save|Apply/.test(b.textContent ?? ''));
  expect(verb).toBeDefined();
  await user.click(verb as HTMLElement);
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  expect(http.callsTo('PUT', SECTION)[0].body).toEqual({ max_object_size: null });
  expect(http.callsTo('PUT', SECTION)[0].headers['if-match']).toBe('"v1"');
});

test('saving the limit reads the Storage status again at once, not at the next poll (#204 item 2)', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Change Largest File…' }));
  const dialog = await screen.findByRole('dialog', { name: /Largest File/ });
  await user.type(within(dialog).getByRole('textbox'), '3');
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  const before = http.callsTo('GET', '/_/api/admin/storage/status').length;
  const verb = (await within(dialog).findAllByRole('button')).find((b) => /Save|Apply|Set/.test(b.textContent ?? ''));
  await user.click(verb as HTMLElement);
  await waitFor(() => expect(http.callsTo('GET', '/_/api/admin/storage/status').length).toBeGreaterThan(before));
});

test('a variable that sets the largest file turns its change action off and names the variable', async () => {
  http.on('GET', '/_/api/admin/config', config({ env_overrides: [{ yaml_path: 'advanced.max_object_size', env: 'DGP_MAX_OBJECT_SIZE', secret: false, value: '1073741824' }] }));
  view();
  const action = await screen.findByRole('button', { name: 'Change Largest File…' });
  expect(action).toBeDisabled();
  expect(action).toHaveAccessibleDescription(/DGP_MAX_OBJECT_SIZE/);
});

test('Log Level: a preset goes through the dry run and the apply with If-Match, and its words name the target', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Change Log Level…' }));
  const dialog = await screen.findByRole('dialog', { name: /Log Level/ });
  expect(dialog).toHaveTextContent('Setting Log level');
  await user.click(within(dialog).getByRole('radio', { name: /^Info/ }));
  await user.click(within(dialog).getByRole('button', { name: 'Continue' }));
  expect(http.callsTo('POST', `${SECTION}/validate`)[0].body).toEqual({ log_level: 'deltaglider_proxy=info,tower_http=info' });
  await user.click(await within(dialog).findByRole('button', { name: 'Save Level' }));
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  expect(http.callsTo('PUT', SECTION)[0].body).toEqual({ log_level: 'deltaglider_proxy=info,tower_http=info' });
  expect(http.callsTo('PUT', SECTION)[0].headers['if-match']).toBe('"v1"');
});

test('a variable that sets the log level turns its change action off and names the variable', async () => {
  http.on('GET', '/_/api/admin/config', config({ env_overrides: [{ yaml_path: 'advanced.log_level', env: 'DGP_LOG_LEVEL', secret: false, value: 'deltaglider_proxy=warn' }] }));
  view();
  const action = await screen.findByRole('button', { name: 'Change Log Level…' });
  expect(action).toBeDisabled();
  expect(action).toHaveAccessibleDescription(/DGP_LOG_LEVEL/);
});

test('TLS: one path without the other keeps Continue off and says why after the field is touched', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Change TLS…' }));
  const dialog = await screen.findByRole('dialog', { name: /TLS/ });
  await user.click(within(dialog).getByRole('checkbox'));
  const [cert] = within(dialog).getAllByRole('textbox');
  await user.type(cert, '/etc/c.pem');
  await user.tab();
  expect(await within(dialog).findByText(/Set both paths/)).toBeInTheDocument();
  expect(within(dialog).getByRole('button', { name: 'Continue' })).toBeDisabled();
});

test('Import Full IAM is off while the YAML owns IAM, with the reason', async () => {
  http.on('GET', '/_/api/admin/config', config({ iam_mode: 'declarative' }));
  view();
  const action = await screen.findByRole('button', { name: 'Import Full IAM…' });
  await waitFor(() => expect(action).toBeDisabled());
  expect(action).toHaveAccessibleDescription(/declarative/i);
});

test('the paused disk is an alert with a link that says where it goes; the filling disk is a status', async () => {
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'backend_paused', largest_file: 1, disk: { path: '/d', free_bytes: 0, total_bytes: 1 }, measured_secs_ago: 1 }));
  renderWithQuery(<AdminBanners onSystem={false} onSessionExpired={vi.fn()} />);
  const alert = await screen.findByRole('alert');
  expect(alert).toHaveTextContent('Uploads are paused: the disk is full.');
  expect(within(alert).getByRole('link')).toHaveTextContent('Open Storage on the System page');
});

test('R1-55: the filling-disk strip can be dismissed for the session; the paused one cannot', async () => {
  sessionStorage.clear();
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'filling_up', largest_file: 1, disk: { path: '/d', free_bytes: 1, total_bytes: 100 }, measured_secs_ago: 1 }));
  const first = renderWithQuery(<AdminBanners onSystem={false} onSessionExpired={vi.fn()} />);
  await userEvent.click(await screen.findByRole('button', { name: 'Dismiss' }));
  expect(document.querySelector('.kit-banner')).toBeNull();
  first.unmount();
  renderWithQuery(<AdminBanners onSystem={false} onSessionExpired={vi.fn()} />);
  await waitFor(() => expect(http.callsTo('GET', '/_/api/admin/storage/status').length).toBeGreaterThan(1));
  expect(document.querySelector('.kit-banner')).toBeNull();
});

test('R1-55: the paused disk strip has no Dismiss', async () => {
  sessionStorage.clear();
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'backend_paused', largest_file: 1, disk: { path: '/d', free_bytes: 0, total_bytes: 1 }, measured_secs_ago: 1 }));
  renderWithQuery(<AdminBanners onSystem={false} onSessionExpired={vi.fn()} />);
  await screen.findByRole('alert');
  expect(screen.queryByRole('button', { name: 'Dismiss' })).toBeNull();
});

test('a read-only config file shows a banner without the server path', async () => {
  http.on('GET', '/_/api/admin/config', config({ config_file_writable: false }));
  renderWithQuery(<AdminBanners onSystem={false} onSessionExpired={vi.fn()} />);
  expect(await screen.findByText(/The config file is read-only/)).toBeInTheDocument();
  expect(document.body.textContent).not.toContain('/etc/dgp.yaml');
});

// R25-6: after a restart-only change, nothing said afterwards that the restart was still pending.
test('the System page says that a restart is pending; the other pages do not', async () => {
  http.on('GET', '/_/api/admin/config', config({ restart_pending: ['listen_addr', 'tls'] }));
  const system = renderWithQuery(<AdminBanners onSystem onSessionExpired={vi.fn()} />);
  expect(await screen.findByText('A restart is pending. The proxy still runs with the old value of listen_addr and tls. The saved value is live after a restart')).toBeInTheDocument();
  system.unmount();
  renderWithQuery(<AdminBanners onSystem={false} onSessionExpired={vi.fn()} />);
  await waitFor(() => expect(http.callsTo('GET', '/_/api/admin/config').length).toBeGreaterThan(1));
  expect(screen.queryByText(/A restart is pending/)).toBeNull();
});

test('no restart pending: no strip', async () => {
  http.on('GET', '/_/api/admin/config', config({ restart_pending: [] }));
  renderWithQuery(<AdminBanners onSystem onSessionExpired={vi.fn()} />);
  await waitFor(() => expect(http.callsTo('GET', '/_/api/admin/config').length).toBeGreaterThan(0));
  expect(document.querySelector('.kit-banner')).toBeNull();
});

test('a session that is not an admin sees no System page and sends no admin request', async () => {
  http.on('GET', '/_/api/whoami', json({ mode: 'iam', user: { name: 'dana', access_key_id: 'AKDANA', is_admin: false, permissions: [] } }));
  http.on('GET', '/_/api/admin/session', json({ valid: true, admin_gui: false }));
  renderWithQuery(
    <GatedSettingsScreen target={{ kind: 'page', route: { page: 'system' }, canonical: null }} navigate={vi.fn()} onBack={vi.fn()} onLogout={vi.fn()} onShowShortcuts={vi.fn()} onSessionExpired={vi.fn()} />,
  );
  expect(await screen.findByText('Access Denied')).toBeInTheDocument();
  expect(screen.queryByRole('heading', { name: 'System' })).toBeNull();
  expect(http.calls.filter((c) => c.path.startsWith('/_/api/admin/') && c.path !== '/_/api/admin/session')).toEqual([]);
});

// #204 (3): the icon and the colour of the Storage status follow its state; the classic card has the same test.
test.each([
  ['healthy', 'ok'],
  ['checking', 'neutral'],
  ['filling_up', 'warn'],
  ['large_paused', 'bad'],
  ['spool_unusable', 'bad'],
] as const)('the Storage status of the %s state has the tone %s', async (state, tone) => {
  http.on('GET', '/_/api/admin/storage/status', json({ state, largest_file: 1024 ** 3, disk: { path: '/d', free_bytes: 1024 ** 3, total_bytes: 1024 ** 4 }, measured_secs_ago: 1, cleanup: { unfinished_uploads: { count: 0, bytes: 0 }, cached_bytes: 0 } }));
  view();
  const row = (await screen.findByText('Status')).closest('.kit-row') as HTMLElement;
  const status = row.querySelector('.kit-status') as HTMLElement;
  expect(status.dataset.tone).toBe(tone);
  expect(status.querySelector('svg') !== null).toBe(tone === 'ok' || tone === 'warn' || tone === 'bad');
});

test('the Dashboard shows the paused-disk alert like every Settings page (R1-24)', async () => {
  http.on('GET', '/_/api/whoami', json({ mode: 'iam', user: { name: 'root', access_key_id: 'AKROOT', is_admin: true, permissions: [{ id: 1, effect: 'Allow', actions: ['*'], resources: ['*'] }] } }));
  http.on('GET', '/_/api/admin/session', json({ valid: true, admin_gui: true }));
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'backend_paused', largest_file: 1, disk: { path: '/d', free_bytes: 0, total_bytes: 1 }, measured_secs_ago: 1 }));
  http.on('GET', '/_/metrics', () => new Response('', { status: 200 }));
  http.on('GET', '/_/api/admin/usage', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/backends', json({ backends: [], default_backend: null }));
  http.on('GET', '/_/api/admin/jobs/runs', json({ runs: [] }));
  renderWithQuery(
    <GatedSettingsScreen target={{ kind: 'page', route: { page: 'dashboard' }, canonical: null }} navigate={vi.fn()} onBack={vi.fn()} onLogout={vi.fn()} onShowShortcuts={vi.fn()} onSessionExpired={vi.fn()} />,
  );
  // The header may also name a panel that did not load (R19-15): the paused-disk alert is one of the alerts.
  await waitFor(() => expect(screen.getAllByRole('alert').map((a) => a.textContent).join(' ')).toContain('Uploads are paused: the disk is full.'));
});

const FAILING = {
  status: {
    healthy: false,
    pending_upload: true,
    push_error: "Upload of the config DB to the sync bucket 'r59-sync' failed: service error: NoSuchKey (status=404 code=NoSuchKey)",
    pull_error: null,
    last_error_at: 1_798_700_000,
    last_pull_ok_at: null,
    last_push_ok_at: null,
  },
};

test('R59-2: a sync whose upload fails says so, with the error and the time, not "Active"', async () => {
  http.on('GET', SECTION, versioned({ config_sync_bucket: 'r59-sync' }));
  http.on('GET', '/_/api/admin/config', config({ config_sync_bucket: 'r59-sync' }));
  http.on('GET', '/_/api/admin/config/sync', json(FAILING));
  view();
  expect(await screen.findByText('Failing')).toBeInTheDocument();
  expect(screen.getByText(/Upload of the config DB to the sync bucket 'r59-sync' failed: service error: NoSuchKey/)).toBeInTheDocument();
  expect(screen.queryByText('Active')).toBeNull();
});

test('R59-2: a healthy sync reads "Active"', async () => {
  http.on('GET', SECTION, versioned({ config_sync_bucket: 'r59-sync' }));
  http.on('GET', '/_/api/admin/config', config({ config_sync_bucket: 'r59-sync' }));
  http.on('GET', '/_/api/admin/config/sync', json({ status: { ...FAILING.status, healthy: true, pending_upload: false, push_error: null, last_error_at: null } }));
  view();
  expect(await screen.findByText('Active')).toBeInTheDocument();
  expect(screen.queryByText('Failing')).toBeNull();
});
