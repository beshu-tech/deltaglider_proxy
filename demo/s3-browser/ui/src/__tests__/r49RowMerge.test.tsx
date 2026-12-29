import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState, type ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import type { AdmissionBlock } from '../adminApi';
import { ToastProvider } from '../kit/Toast';
import { AdmissionView } from '../next/AdmissionPage';
import { BackendDetail } from '../next/BackendsPage';
import { ExternalAuthView } from '../next/ExternalAuthPage';
import { GroupDetail } from '../next/GroupsPage';
import { ReplicationView } from '../next/RulesPage';
import { UserDetail } from '../next/UsersPage';
import { json, mockFetch, type RecordedRequest } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

// Two admins edit one row: no change of the other admin is lost without a named line and a tick (UX hunt r49).
let http: ReturnType<typeof mockFetch>;
let serial = 0;

/** A section store that refuses a stale If-Match and replaces the top-level fields of a PUT. */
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

/** An IAM row store that refuses a stale If-Match, applies the body and moves the version. */
function rowStore<T extends Record<string, unknown>>(list: string, put: string, first: T, rest: unknown[] = []) {
  const s = { row: first as Record<string, unknown> };
  http.on('GET', list, () => json([s.row, ...rest]));
  http.on('PUT', put, (req: RecordedRequest) => () => {
    if (req.headers['if-match'] !== `"${String(s.row.version)}"`) return json({ error: 'stale_version', message: 'changed' }, 409);
    s.row = { ...s.row, ...(req.body as object), version: `v${++serial}` };
    return json(s.row);
  });
  return { s, other: (change: object) => { s.row = { ...s.row, ...change, version: `x${++serial}` }; } };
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

// R49-1
const BK = { name: 'aws-dr', type: 's3', endpoint: 'https://s3.example.com', region: 'eu-west-1', force_path_style: true, access_key_id: 'aws-dr-key', secret_access_key: null };
const MAIN = { ...BK, name: 'main', access_key_id: 'main-key' };
const info = (b: typeof BK) => ({ name: b.name, backend_type: 's3', path: null, endpoint: b.endpoint, region: b.region, force_path_style: b.force_path_style, has_credentials: true, access_key_id: b.access_key_id, encryption: { mode: 'none', has_key: false, shim_active: false }, health: { status: 'healthy', detail: null, probed_at: 1 } });

test('R49-1 Edit Connection: a field both admins changed asks a tick, a field only the other admin changed stays and shows', async () => {
  const user = userEvent.setup();
  const store = sectionStore('storage', { backends: [MAIN, BK], default_backend: 'main' });
  http.on('GET', '/_/api/admin/backends', () => json({ backends: (store.s.body.backends as Array<typeof BK>).map(info), default_backend: 'main' }));
  screenOf(<BackendDetail name="aws-dr" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Edit Connection…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Connection of aws-dr' });
  const region = within(dialog).getByRole('textbox', { name: 'Region' });
  await user.clear(region);
  await user.type(region, 'eu-central-1');
  store.other({ backends: [MAIN, { ...BK, region: 'us-east-2', force_path_style: false }], default_backend: 'main' });
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  expect(await within(dialog).findByText(/Their change stays: Path-Style URLs\. You both changed: Region/)).toBeInTheDocument();
  expect(within(dialog).getByRole('textbox', { name: 'Region' })).toHaveValue('eu-central-1');
  expect(within(dialog).getByRole('switch', { name: /Path-Style URLs/ })).not.toBeChecked();
  const save = within(dialog).getByRole('button', { name: 'Save' });
  expect(save).toBeDisabled();
  expect((store.s.body.backends as Array<typeof BK>)[1]).toMatchObject({ region: 'us-east-2', force_path_style: false });
  await user.click(within(dialog).getByRole('checkbox', { name: 'Replace Region' }));
  await user.click(save);
  await waitFor(() => expect((store.s.body.backends as Array<typeof BK>)[1]).toMatchObject({ region: 'eu-central-1', force_path_style: false }));
});

// R49-2
const EXT = '/_/api/admin/ext-auth';
const P1 = { id: 1, name: 'google', provider_type: 'oidc', enabled: true, priority: 0, display_name: 'Google', client_id: 'cid', client_secret: '****', issuer_url: 'https://accounts.google.com', scopes: 'openid email', extra_config: {}, created_at: '', updated_at: '', version: 'p1' };
const R1 = { id: 7, provider_id: 1, priority: 0, match_type: 'email_glob', match_field: 'email', match_value: '*@co.com', group_id: 3, created_at: '', version: 'r1' };
const ENG = { id: 3, name: 'engineering', description: 'Build', permissions: [{ id: 5, effect: 'Allow', actions: ['read'], resources: ['*'] }], member_ids: [], created_at: '', version: 'g1' };

const extStores = () => {
  const provider = rowStore(`${EXT}/providers`, `${EXT}/providers/1`, P1);
  const rule = rowStore(`${EXT}/mappings`, `${EXT}/mappings/7`, R1);
  http.on('GET', `${EXT}/identities`, json([]));
  http.on('GET', '/_/api/admin/groups', json([ENG]));
  http.on('GET', '/_/api/admin/users', json([]));
  return { provider, rule };
};

/** After the refusal the read fails: Save stays off, a second press sends nothing, and Read Again brings the tick back with the draft. */
async function readFailsAfterRefusal(dialog: HTMLElement, saveName: string, listPath: string, field: string, value: string) {
  const user = userEvent.setup();
  http.on('GET', listPath, () => json({ error: 'down' }, 503));
  const before = http.calls.filter((c) => c.method === 'PUT').length;
  await user.click(within(dialog).getByRole('button', { name: saveName }));
  expect(await within(dialog).findByRole('button', { name: 'Read Again' })).toBeInTheDocument();
  const save = within(dialog).getByRole('button', { name: saveName });
  expect(save).toBeDisabled();
  await user.click(save);
  expect(http.calls.filter((c) => c.method === 'PUT').length).toBe(before + 1);
  expect(within(dialog).getByRole('textbox', { name: field })).toHaveValue(value);
}

test('R49-2 Edit Provider: a failed read after the refusal turns Save off and offers Read Again', async () => {
  const user = userEvent.setup();
  const { provider } = extStores();
  screenOf(<ExternalAuthView onSessionExpired={vi.fn()} />);
  await user.click(within(await openMenu('Google')).getByRole('menuitem', { name: 'Edit Provider…' }));
  const dialog = await screen.findByRole('dialog');
  await user.type(within(dialog).getByRole('textbox', { name: 'Display Name' }), '!');
  provider.other({ display_name: 'Theirs' });
  await readFailsAfterRefusal(dialog, 'Save', `${EXT}/providers`, 'Display Name', 'Google!');
  http.on('GET', `${EXT}/providers`, () => json([provider.s.row]));
  await user.click(within(dialog).getByRole('button', { name: 'Read Again' }));
  expect(await within(dialog).findByRole('checkbox', { name: 'Replace Display name' })).toBeInTheDocument();
});

test('R49-2 Edit mapping Rule: a failed read after the refusal turns Save off and offers Read Again', async () => {
  const user = userEvent.setup();
  const { rule } = extStores();
  screenOf(<ExternalAuthView onSessionExpired={vi.fn()} />);
  await user.click(within(await openMenu('Email pattern *@co.com')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.type(within(dialog).getByRole('textbox', { name: 'Value' }), 'x');
  rule.other({ match_value: '*@b.com' });
  await readFailsAfterRefusal(dialog, 'Save Rule', `${EXT}/mappings`, 'Value', '*@co.comx');
});

test('R49-2 Rename Group: a failed read after the refusal turns Save off and offers Read Again', async () => {
  const user = userEvent.setup();
  const group = rowStore('/_/api/admin/groups', '/_/api/admin/groups/3', ENG);
  http.on('GET', '/_/api/admin/users', json([]));
  screenOf(<GroupDetail name="engineering" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Rename Group…' }));
  const dialog = screen.getByRole('dialog', { name: 'Rename Group engineering' });
  const name = within(dialog).getByRole('textbox', { name: 'Name' });
  await user.clear(name);
  await user.type(name, 'mine');
  group.other({ name: 'theirs' });
  await readFailsAfterRefusal(dialog, 'Rename', '/_/api/admin/groups', 'Name', 'mine');
});

// R49-3
test('R49-3 group Edit Permission Rule: the same rule changed by both keeps the draft and asks a tick', async () => {
  const user = userEvent.setup();
  const group = rowStore('/_/api/admin/groups', '/_/api/admin/groups/3', ENG);
  http.on('GET', '/_/api/admin/users', json([]));
  screenOf(<GroupDetail name="engineering" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: /^Allow/ }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Permission Rule' });
  await user.click(within(dialog).getByRole('checkbox', { name: /^Write/ }));
  group.other({ permissions: [{ id: 6, effect: 'Allow', actions: ['read', 'list'], resources: ['*'] }] });
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await within(dialog).findByText(/You both changed: Actions/)).toBeInTheDocument();
  expect(within(dialog).getByRole('checkbox', { name: /^Write/ })).toBeChecked();
  expect(dialog.textContent).not.toMatch(/or was removed/);
  const save = within(dialog).getByRole('button', { name: 'Save Rule' });
  expect(save).toBeDisabled();
  await user.click(within(dialog).getByRole('checkbox', { name: 'Replace Actions' }));
  await user.click(save);
  await waitFor(() => expect((group.s.row.permissions as Array<{ actions: string[] }>)[0].actions).toEqual(['read', 'write']));
});

test('R49-3 user Edit Permission Rule: the same rule changed by both keeps the draft and asks a tick', async () => {
  const user = userEvent.setup();
  const CI = { id: 9, name: 'ci-uploader', access_key_id: 'AKCI', enabled: true, created_at: '', permissions: [{ id: 5, effect: 'Allow', actions: ['read'], resources: ['releases/*'] }], group_ids: [], version: 'u1' };
  const row = rowStore('/_/api/admin/users', '/_/api/admin/users/9', CI);
  http.on('GET', '/_/api/admin/groups', json([]));
  screenOf(<UserDetail name="ci-uploader" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: /releases/ }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Permission Rule' });
  await user.click(within(dialog).getByRole('checkbox', { name: /^Write/ }));
  row.other({ permissions: [{ id: 6, effect: 'Allow', actions: ['read', 'list'], resources: ['releases/*'] }] });
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await within(dialog).findByText(/You both changed: Actions/)).toBeInTheDocument();
  await user.click(within(dialog).getByRole('checkbox', { name: 'Replace Actions' }));
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect((row.s.row.permissions as Array<{ actions: string[] }>)[0].actions).toEqual(['read', 'write']));
});

const MAINT: AdmissionBlock = { name: 'maint', match: { bucket: 'builds' }, action: { type: 'reject', status: 503 } };
const OTHER: AdmissionBlock = { name: 'other', match: {}, action: 'continue' };

test('R49-3 Request rules Edit Rule: the same rule changed by both keeps the draft and asks a tick; the server order stays', async () => {
  const user = userEvent.setup();
  const store = sectionStore('admission', { blocks: [MAINT, OTHER] });
  screenOf(<AdmissionView search="" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  await user.click(within(await openMenu('maint')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Rule' });
  const status = within(dialog).getByRole('textbox', { name: 'Status Code' });
  await user.clear(status);
  await user.type(status, '429');
  store.other({ blocks: [OTHER, { ...MAINT, action: { type: 'reject', status: 500 } }] });
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await within(dialog).findByText(/You both changed: Then/)).toBeInTheDocument();
  expect(within(dialog).getByRole('textbox', { name: 'Status Code' })).toHaveValue('429');
  await user.click(within(dialog).getByRole('checkbox', { name: 'Replace Then' }));
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(store.s.body.blocks).toEqual([OTHER, { ...MAINT, action: { type: 'reject', status: 429 } }]));
});

// R49-5
/** The page under a URL that follows `navigate`, as the app router does: Edit Rule opens through `?rule=`. */
function RoutedReplication() {
  const [search, setSearch] = useState('');
  return <ReplicationView search={search} navigate={(url) => setSearch(new URL(url, 'http://x').search)} onSessionExpired={vi.fn()} />;
}
test('R49-5 after a refusal the dialog shows the value of a field that only the other admin changed', async () => {
  const user = userEvent.setup();
  const R = { name: 'r1', enabled: true, source: { bucket: 'src', prefix: '' }, destination: { bucket: 'dst', prefix: '' }, interval: '24h', batch_size: 100, replicate_deletes: false, conflict: 'newer-wins', include_globs: [], exclude_globs: [], strict_content_diff: true };
  const store = sectionStore('storage', { replication: { enabled: true, tick_interval: '30s', rules: [R] } });
  http.on('GET', '/_/api/admin/jobs', json({ workers: {}, jobs: [] }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'src' }, { name: 'dst' }] }));
  screenOf(<RoutedReplication />);
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  const batch = within(dialog).getByRole('textbox', { name: 'Batch Size' });
  await user.clear(batch);
  await user.type(batch, '50');
  store.other({ replication: { enabled: true, tick_interval: '30s', rules: [{ ...R, interval: '12h' }] } });
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(dialog.textContent).toMatch(/Their change stays: Interval/));
  expect(within(dialog).getByRole('textbox', { name: 'Interval' })).toHaveValue('12h');
  expect(within(dialog).getByRole('textbox', { name: 'Batch Size' })).toHaveValue('50');
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect((store.s.body.replication as { rules: Array<typeof R> }).rules[0]).toMatchObject({ interval: '12h', batch_size: 50 }));
});
