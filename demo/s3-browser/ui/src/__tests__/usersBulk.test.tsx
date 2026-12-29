// Users selection mode and its bulk actions (#213): one request each, a refusal applies none.
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import SettingsPage from '../next/SettingsPage';
import { settingsRoute } from '../nextUi';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { useUrlRouter } from '../useUrlRouter';

const ENGINEERING = { id: 1, name: 'Engineering', description: '', permissions: [], member_ids: [4], created_at: '', version: 'g1' };
const OPS = { id: 2, name: 'Ops', description: '', permissions: [], member_ids: [], created_at: '', version: 'g2' };
const user = (id: number, name: string, enabled = true) => ({ id, name, access_key_id: `AK${id}`, enabled, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: [], version: `v${id}` });
const CI = user(3, 'ci-uploader');
const DANA = user(4, 'dana', false);
const EVE = user(5, 'eve');

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  vi.stubGlobal('isSecureContext', true);
  http.on('GET', '/_/api/admin/users', json([CI, DANA, EVE]));
  http.on('GET', '/_/api/admin/groups', json([ENGINEERING, OPS]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
});
afterEach(() => vi.unstubAllGlobals());

function Harness() {
  const r = useUrlRouter();
  const route = settingsRoute(r.subPath);
  // NextFrame owns the toast region in the app.
  return (
    <ToastProvider>
      {route ? <SettingsPage route={route} search={r.search} navigate={r.navigate} onLogout={vi.fn()} onShowShortcuts={vi.fn()} onSessionExpired={vi.fn()} /> : <p>Elsewhere</p>}
    </ToastProvider>
  );
}

function open() {
  window.history.replaceState(null, '', '/_/admin/access/users?ui=next');
  return renderWithQuery(<Harness />);
}

const writes = () => http.calls.filter((c) => c.method !== 'GET');

async function select(u: ReturnType<typeof userEvent.setup>, ...names: string[]) {
  for (const n of names) await u.click(await screen.findByRole('checkbox', { name: `Select ${n}` }));
}

test('a checked row starts selection mode: count, Cancel, Select All and the action bar; Esc ends it and gives focus back', async () => {
  const u = userEvent.setup();
  open();
  const box = await screen.findByRole('checkbox', { name: 'Select ci-uploader' });
  expect(screen.queryByRole('toolbar', { name: 'Actions for Selection' })).toBeNull();
  await u.click(box);
  expect(await screen.findByText('1 Selected')).toBeInTheDocument();
  const bar = screen.getByRole('toolbar', { name: 'Actions for Selection' });
  expect(within(bar).getAllByRole('button').map((b) => b.textContent)).toEqual(['Add to Group…', 'Enable', 'Disable']);
  // ci-uploader is enabled already: Enable has nothing to do.
  expect(within(bar).getByRole('button', { name: 'Enable' })).toBeDisabled();
  // The name is not a link while selecting: a press on the row selects it.
  expect(screen.queryByRole('link', { name: 'ci-uploader' })).toBeNull();
  await u.click(screen.getByRole('button', { name: 'Select All' }));
  expect(screen.getByText('3 Selected')).toBeInTheDocument();
  await u.click(screen.getByRole('button', { name: 'Select None' }));
  expect(screen.queryByRole('toolbar', { name: 'Actions for Selection' })).toBeNull();

  await u.click(screen.getByRole('checkbox', { name: 'Select dana' }));
  await u.keyboard('{Escape}');
  expect(screen.queryByText('1 Selected')).toBeNull();
  await waitFor(() => expect(screen.getByRole('checkbox', { name: 'Select dana' })).toHaveFocus());
  expect(writes()).toEqual([]);
});

test('Add to Group: one PUT with add_member_ids for every selected user, then the selection ends', async () => {
  const u = userEvent.setup();
  http.on('PUT', '/_/api/admin/groups/1', json({ ...ENGINEERING, member_ids: [3, 4, 5] }));
  open();
  await select(u, 'ci-uploader', 'dana', 'eve');
  await u.click(screen.getByRole('button', { name: 'Add to Group…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add 3 Users to a Group' });
  // Engineering already has dana: the dialog says what changes.
  await u.click(within(dialog).getByRole('radio', { name: /Engineering/ }));
  expect(dialog).toHaveTextContent('2 users join Engineering; dana is in it already');
  await u.click(within(dialog).getByRole('button', { name: 'Add to Group' }));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(writes()).toEqual([expect.objectContaining({ method: 'PUT', path: '/_/api/admin/groups/1', body: { add_member_ids: [3, 4, 5] } })]);
  expect(await screen.findByText('2 users added to Engineering')).toBeInTheDocument();
  expect(screen.queryByRole('toolbar', { name: 'Actions for Selection' })).toBeNull();
});

test('Add to Group refused: the dialog stays with the reason, nothing else is sent, the selection stays', async () => {
  const u = userEvent.setup();
  http.on('PUT', '/_/api/admin/groups/2', json({ error: 'not_found', message: 'user 5 not found' }, 404));
  open();
  await select(u, 'ci-uploader', 'eve');
  await u.click(screen.getByRole('button', { name: 'Add to Group…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add 2 Users to a Group' });
  await u.click(within(dialog).getByRole('radio', { name: /Ops/ }));
  await u.click(within(dialog).getByRole('button', { name: 'Add to Group' }));
  expect(await within(dialog).findByText(/user 5 not found/i)).toBeInTheDocument();
  expect(writes()).toHaveLength(1);
  expect(screen.getByText('2 Selected')).toBeInTheDocument();
});

test('Disable: one PATCH for the selection, a toast with Undo that sends the inverse for the users that changed', async () => {
  const u = userEvent.setup();
  http.on('PATCH', '/_/api/admin/users', json({ changed: [3, 5], users: [{ id: 3, version: 'n3' }, { id: 5, version: 'n5' }] }));
  open();
  await select(u, 'ci-uploader', 'dana', 'eve');
  await u.click(screen.getByRole('button', { name: 'Disable' }));
  expect(await screen.findByText('2 users disabled')).toBeInTheDocument();
  expect(screen.queryByRole('toolbar', { name: 'Actions for Selection' })).toBeNull();
  expect(writes()).toEqual([expect.objectContaining({ method: 'PATCH', path: '/_/api/admin/users', body: { users: [{ id: 3, version: 'v3' }, { id: 4, version: 'v4' }, { id: 5, version: 'v5' }], enabled: false } })]);
  await u.click(screen.getByRole('button', { name: 'Undo' }));
  await waitFor(() => expect(writes()).toHaveLength(2));
  expect(writes()[1]).toEqual(expect.objectContaining({ method: 'PATCH', body: { users: [{ id: 3, version: 'n3' }, { id: 5, version: 'n5' }], enabled: true } }));
});

test('Disable refused (own identity, last admin): the reason in a toast, nothing changes, the selection stays', async () => {
  const u = userEvent.setup();
  http.on('PATCH', '/_/api/admin/users', json({ error: 'own_identity', message: 'You cannot disable eve: you are signed in as this user' }, 409));
  open();
  await select(u, 'eve');
  await u.click(screen.getByRole('button', { name: 'Disable' }));
  expect(await screen.findByText(/You cannot disable eve: you are signed in as this user/)).toBeInTheDocument();
  expect(writes()).toHaveLength(1);
  expect(screen.getByText('1 Selected')).toBeInTheDocument();
});

test('declarative IAM: no selection, the YAML owns the users', async () => {
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'declarative', env_overrides: [] }));
  open();
  expect(await screen.findByRole('link', { name: 'ci-uploader' })).toBeInTheDocument();
  await screen.findByText(/Read-only: the YAML configuration owns users/);
  expect(screen.queryByRole('checkbox', { name: /^Select/ })).toBeNull();
});

const OWN = { error: 'own_identity', message: 'You cannot disable eve: you are signed in as this user' };

test('the row menu Disable shows the same refusal as the batch', async () => {
  const u = userEvent.setup();
  http.on('PUT', '/_/api/admin/users/5', json(OWN, 409));
  open();
  await u.click(await screen.findByRole('button', { name: 'eve Menu' }));
  await u.click(screen.getByRole('menuitem', { name: 'Disable' }));
  expect(await screen.findByText(/You cannot disable eve: you are signed in as this user/)).toBeInTheDocument();
  expect(writes()).toEqual([expect.objectContaining({ method: 'PUT', path: '/_/api/admin/users/5', body: { enabled: false } })]);
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull(); // UX r9 #15
});

test('the Enabled switch of the user page shows the same refusal and stays on', async () => {
  const u = userEvent.setup();
  http.on('PUT', '/_/api/admin/users/5', json(OWN, 409));
  window.history.replaceState(null, '', '/_/admin/access/users/eve?ui=next');
  renderWithQuery(<Harness />);
  const sw = await screen.findByRole('switch', { name: /Enabled/ });
  await u.click(sw);
  expect(await screen.findByText(/You cannot disable eve: you are signed in as this user/)).toBeInTheDocument();
  await waitFor(() => expect(sw).toBeChecked());
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull(); // UX r9 #15: a refusal offers no Retry
});

test('selecting a user keeps every column: headers and cells stay as many, the row menu becomes a gap', async () => {
  const u = userEvent.setup();
  open();
  const table = await screen.findByRole('table');
  const headers = within(table).getAllByRole('columnheader').length;
  const cells = within(within(table).getAllByRole('row')[1]).getAllByRole('cell').length;
  expect(within(table).getAllByRole('button', { name: /Menu$/ })).toHaveLength(3);
  await select(u, 'ci-uploader');
  await screen.findByText('1 Selected');
  expect(within(table).getAllByRole('columnheader')).toHaveLength(headers);
  expect(within(within(table).getAllByRole('row')[1]).getAllByRole('cell')).toHaveLength(cells);
  expect(within(table).queryByRole('button', { name: /Menu$/ })).toBeNull();
});
