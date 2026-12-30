import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState, type ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { BackendDetail } from '../next/BackendsPage';
import { ExternalAuthView } from '../next/ExternalAuthPage';
import { GroupDetail } from '../next/GroupsPage';
import { ReplicationView } from '../next/RulesPage';
import { json, mockFetch, type RecordedRequest } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

// R56-1: a dialog whose row another admin removed closes, names the removal, and reads the rows again (one shared path).
let http: ReturnType<typeof mockFetch>;
let serial = 0;

function sectionStore(section: string, first: Record<string, unknown>) {
  const s = { body: first, version: 1 };
  const path = `/_/api/admin/config/section/${section}`;
  const reply = () => new Response(JSON.stringify(s.body), { headers: { 'content-type': 'application/json', etag: `"v${s.version}"` } });
  http.on('GET', path, () => reply());
  http.on('PUT', path, (req: RecordedRequest) => {
    if (req.headers['if-match'] !== `"v${s.version}"`) return json({ error: `${section} section changed` }, 409);
    s.body = { ...s.body, ...(req.body as object) };
    s.version += 1;
    return new Response(JSON.stringify({ ok: true, warnings: [], requires_restart: false }), { headers: { 'content-type': 'application/json', etag: `"v${s.version}"` } });
  });
  return { s, path, other: (body: Record<string, unknown>) => { s.body = body; s.version += 1; } };
}

function rowStore<T extends Record<string, unknown>>(list: string, put: string, first: T) {
  const s = { row: first as Record<string, unknown>, rows: [first] as Array<Record<string, unknown>> };
  http.on('GET', list, () => json(s.rows.length > 0 ? [s.row] : []));
  http.on('PUT', put, (req: RecordedRequest) => () => {
    if (req.headers['if-match'] !== `"${String(s.row.version)}"`) return json({ error: 'stale_version', message: 'changed' }, 409);
    s.row = { ...s.row, ...(req.body as object), version: `v${++serial}` };
    return json(s.row);
  });
  return { s, other: (change: object) => { s.row = { ...s.row, ...change, version: `x${++serial}` }; }, delete: () => { s.rows = []; } };
}

beforeEach(() => {
  http = mockFetch();
  serial = 0;
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [], oauth_callback_url: 'https://proxy.example/cb', bucket_policies: {} }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/whoami', json({ mode: 'iam', user: null }));
});

const screenOf = (ui: ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );
const openMenu = async (name: string) => {
  await userEvent.setup().click(await screen.findByRole('button', { name: `${name} Menu` }));
  return screen.findByRole('menu');
};
const closed = (name: string) => waitFor(() => expect(screen.queryByRole('dialog', { name })).toBeNull());

const RULE = { id: 5, effect: 'Allow', actions: ['read'], resources: ['*'] };
const ENG = { id: 3, name: 'engineering', description: 'Build', permissions: [RULE], member_ids: [], created_at: '', version: 'g1' };

test('R56-1 group Edit Permission Rule: a rule that the other admin removed closes the dialog, names the removal and reads the groups again', async () => {
  const user = userEvent.setup();
  const group = rowStore('/_/api/admin/groups', '/_/api/admin/groups/3', ENG);
  http.on('GET', '/_/api/admin/users', json([]));
  screenOf(<GroupDetail name="engineering" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: /^Allow/ }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Permission Rule' });
  await user.click(within(dialog).getByRole('checkbox', { name: /^Write/ }));
  group.other({ permissions: [] });
  const reads = () => http.callsTo('GET', '/_/api/admin/groups').length;
  const before = reads();
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await screen.findByText('The rule was removed by another admin, so nothing was saved')).toBeInTheDocument();
  await closed('Edit Permission Rule');
  await waitFor(() => expect(reads()).toBeGreaterThan(before));
  expect(http.callsTo('PUT', '/_/api/admin/groups/3')).toHaveLength(1);
});

test('R56-1 group Remove Rule: a rule that the other admin removed is named as removed once the change is applied again', async () => {
  const user = userEvent.setup();
  const group = rowStore('/_/api/admin/groups', '/_/api/admin/groups/3', ENG);
  http.on('GET', '/_/api/admin/users', json([]));
  screenOf(<GroupDetail name="engineering" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: /^Allow/ }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Permission Rule' });
  group.other({ permissions: [] });
  await user.click(within(dialog).getByRole('button', { name: 'Remove Rule' }));
  await user.click(await screen.findByRole('button', { name: 'Reload and Apply' }));
  expect(await screen.findByText('The rule was removed by another admin, so nothing was saved')).toBeInTheDocument();
  expect(screen.queryByText(/The item changed or was removed in the meantime/)).toBeNull();
});

const BK = { name: 'aws-dr', type: 's3', endpoint: 'https://s3.example.com', region: 'eu-west-1', force_path_style: true, access_key_id: 'aws-dr-key', secret_access_key: null };
const MAIN = { ...BK, name: 'main', access_key_id: 'main-key' };
const info = (b: typeof BK) => ({ name: b.name, backend_type: 's3', path: null, endpoint: b.endpoint, region: b.region, force_path_style: b.force_path_style, has_credentials: true, access_key_id: b.access_key_id, encryption: { mode: 'none', encrypts: false }, capability: null });

test('R56-1 Edit Connection: a backend that the other admin removed closes the dialog and names the removal', async () => {
  const user = userEvent.setup();
  const store = sectionStore('storage', { backends: [MAIN, BK], default_backend: 'main' });
  http.on('GET', '/_/api/admin/backends', () => json({ backends: (store.s.body.backends as Array<typeof BK>).map(info), default_backend: 'main' }));
  screenOf(<BackendDetail name="aws-dr" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Edit Connection…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Connection of aws-dr' });
  const region = within(dialog).getByRole('textbox', { name: 'Region' });
  await user.clear(region);
  await user.type(region, 'eu-central-1');
  store.other({ backends: [MAIN], default_backend: 'main' });
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  expect(await screen.findByText('The backend aws-dr was removed by another admin, so nothing was saved')).toBeInTheDocument();
  await closed('Edit Connection of aws-dr');
});

const EXT = '/_/api/admin/ext-auth';
const P1 = { id: 1, name: 'google', provider_type: 'oidc', enabled: true, priority: 0, display_name: 'Google', client_id: 'cid', client_secret: '****', issuer_url: 'https://accounts.google.com', scopes: 'openid email', extra_config: {}, created_at: '', updated_at: '', version: 'p1' };
const R1 = { id: 7, provider_id: 1, priority: 0, match_type: 'email_glob', match_field: 'email', match_value: '*@co.com', group_id: 3, created_at: '', version: 'r1' };

test('R56-1 Edit mapping Rule: a rule that the other admin removed closes the dialog and names the removal', async () => {
  const user = userEvent.setup();
  rowStore(`${EXT}/providers`, `${EXT}/providers/1`, P1);
  const rule = rowStore(`${EXT}/mappings`, `${EXT}/mappings/7`, R1);
  http.on('GET', `${EXT}/identities`, json([]));
  http.on('GET', '/_/api/admin/groups', json([ENG]));
  http.on('GET', '/_/api/admin/users', json([]));
  screenOf(<ExternalAuthView onSessionExpired={vi.fn()} />);
  await user.click(within(await openMenu('Email pattern *@co.com')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.type(within(dialog).getByRole('textbox', { name: 'Value' }), 'x');
  rule.other({ match_value: '*@b.com' });
  rule.delete();
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await screen.findByText('The rule was removed by another admin, so nothing was saved')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
});

function RoutedReplication() {
  const [search, setSearch] = useState('');
  return <ReplicationView search={search} navigate={(url) => setSearch(new URL(url, 'http://x').search)} onSessionExpired={vi.fn()} />;
}

test('R56-1 replication Edit Rule: a rule that the other admin removed closes the dialog and names the removal', async () => {
  const user = userEvent.setup();
  const R = { name: 'r1', enabled: true, source: { bucket: 'src', prefix: '' }, destination: { bucket: 'dst', prefix: '' }, interval: '24h', batch_size: 100, replicate_deletes: false, conflict: 'newer-wins', include_globs: [], exclude_globs: [], strict_content: false };
  const store = sectionStore('storage', { replication: { enabled: true, tick_interval: '30s', rules: [R] } });
  http.on('GET', '/_/api/admin/jobs', json({ workers: {}, jobs: [] }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'src' }, { name: 'dst' }] }));
  screenOf(<RoutedReplication />);
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  const batch = within(dialog).getByRole('textbox', { name: 'Batch Size' });
  await user.clear(batch);
  await user.type(batch, '50');
  store.other({ replication: { enabled: true, tick_interval: '30s', rules: [] } });
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await screen.findByText('The rule r1 was removed by another admin, so nothing was saved')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
});
