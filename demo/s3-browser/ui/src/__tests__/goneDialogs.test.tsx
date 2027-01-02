/**
 * R20-1/2/7 and the gone class (members: `goneMembers.test.ts`): an item that another admin deleted answers
 * "This <item> no longer exists." in both interfaces, the dialog or page closes, and the dependent rows drop.
 */
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import AuthenticationPanel from '../components/AuthenticationPanel';
import BackendsPanel from '../components/BackendsPanel';
import JobsPanel from '../components/jobs/JobsPanel';
import SessionsPanel from '../components/SessionsPanel';
import { ToastProvider } from '../kit/Toast';
import { GroupDetail } from '../next/GroupsPage';
import { JobsList } from '../next/JobsPage';
import { UserDetail, UsersList } from '../next/UsersPage';
import { gone, json, mockFetch, mockSignInLists } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const CI = { id: 3, name: 'ci-uploader', access_key_id: 'AKCIUPLOADER01', enabled: true, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: [], version: 'u1' };
const DANA = { id: 4, name: 'dana', access_key_id: 'AKDANA', enabled: true, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: [], version: 'u2' };
const ENG = { id: 1, name: 'engineering', description: '', permissions: [], member_ids: [3], created_at: '', version: 'g1' };
const OPS = { id: 2, name: 'ops', description: '', permissions: [], member_ids: [], created_at: '', version: 'g2' };

let http: ReturnType<typeof mockFetch>;
const navigate = vi.fn();

beforeEach(() => {
  http = mockFetch();
  mockSignInLists(http);
  navigate.mockReset();
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/groups', json([ENG, OPS]));
});
afterEach(() => vi.unstubAllGlobals());

const screenOf = (ui: ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={navigate}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );
const usersList = () => <UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />;
const userDetail = (name: string) => <UserDetail name={name} navigate={navigate} onSessionExpired={vi.fn()} />;
const closed = () => waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());

test('R20-1 next Users: Delete User of a user that another admin deleted says so, closes the dialog and drops the row', async () => {
  let users = [CI, DANA];
  http.on('GET', '/_/api/admin/users', () => json(users));
  http.on('DELETE', '/_/api/admin/users/4', () => {
    users = [CI];
    return gone('user');
  });
  const user = userEvent.setup();
  screenOf(usersList());
  await user.click(await screen.findByRole('button', { name: 'dana Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Delete User…' }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Delete User' }));
  expect(await screen.findByText('This user no longer exists.')).toBeInTheDocument();
  await closed();
  await waitFor(() => expect(screen.queryByRole('link', { name: 'dana' })).toBeNull());
  expect(screen.getByRole('link', { name: 'ci-uploader' })).toBeInTheDocument();
});

test('R20-1 next User page: Delete User and Rotate Secret Key of a deleted user close the dialog and leave the page', async () => {
  for (const [open, confirm] of [['Delete User…', 'Delete User'], ['Rotate Secret Key…', 'Rotate Secret Key']] as const) {
    navigate.mockReset();
    http.on('GET', '/_/api/admin/users', json([CI, DANA]));
    http.on('DELETE', '/_/api/admin/users/4', gone('user'));
    http.on('PUT', '/_/api/admin/users/4', gone('user'));
    const user = userEvent.setup();
    const { unmount } = screenOf(userDetail('dana'));
    await user.click(await screen.findByRole('button', { name: open }));
    await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: confirm }));
    expect(await screen.findByText('This user no longer exists.')).toBeInTheDocument();
    await closed();
    await waitFor(() => expect(navigate).toHaveBeenCalledWith(expect.stringContaining('/users'), { replace: true }));
    unmount();
  }
});

test('R20-1 next Group page: Rename and Add Members of a deleted group close the dialog and leave the page', async () => {
  http.on('GET', '/_/api/admin/users', json([CI, DANA]));
  http.on('PUT', '/_/api/admin/groups/1', gone('group'));
  const user = userEvent.setup();
  screenOf(<GroupDetail name="engineering" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Add Members…' }));
  const add = await screen.findByRole('dialog', { name: 'Add Members to engineering' });
  await user.click(within(add).getByRole('checkbox', { name: /dana/ }));
  await user.click(within(add).getByRole('button', { name: 'Add Member' }));
  expect(await screen.findByText('This group no longer exists.')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(navigate).toHaveBeenCalledWith(expect.stringContaining('/groups'), { replace: true });
  navigate.mockReset();
  await user.click(screen.getByRole('button', { name: 'Rename Group…' }));
  const rename = await screen.findByRole('dialog', { name: 'Rename Group engineering' });
  await user.type(within(rename).getByRole('textbox'), '2');
  await user.click(within(rename).getByRole('button', { name: 'Rename' }));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(navigate).toHaveBeenCalledWith(expect.stringContaining('/groups'), { replace: true });
});

test('R53-2 next Group page: Add Members of a user that another admin deleted closes the dialog, stays on the group and reads the users again', async () => {
  let users = [CI, DANA];
  http.on('GET', '/_/api/admin/users', () => json(users));
  http.on('PUT', '/_/api/admin/groups/1', () => {
    users = [CI];
    return gone('user');
  });
  const user = userEvent.setup();
  screenOf(<GroupDetail name="engineering" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Add Members…' }));
  const add = await screen.findByRole('dialog', { name: 'Add Members to engineering' });
  await user.click(within(add).getByRole('checkbox', { name: /dana/ }));
  await user.click(within(add).getByRole('button', { name: 'Add Member' }));
  expect(await screen.findByText('This user no longer exists.')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  expect(navigate).not.toHaveBeenCalled();
  // The users are read again: no user is left to add.
  await waitFor(() => expect(screen.getByRole('button', { name: 'Add Members…' })).toBeDisabled());
});

test('R20-1 next Jobs: Remove From List of a job that is gone closes the dialog and goes back to the list', async () => {
  const job = { id: 'maintenance:7', job_id: 'maintenance:7', kind: 'delete', name: 'releases', scope: { bucket: 'releases' }, trigger: 'oneoff', status: 'completed', progress: { processed: 3, bytes: 0, failed: 0, skipped: 0 }, origin: 'file-browser', started_at: 1_700_000_000, finished_at: 1_700_000_050, detail: {} };
  http.on('GET', '/_/api/admin/jobs/runs', json({ runs: [job] }));
  http.on('POST', '/_/api/admin/jobs/maintenance%3A7/delete', gone('job'));
  const user = userEvent.setup();
  screenOf(<JobsList search="?job=maintenance%3A7" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Remove From List…' }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: /Remove/ }));
  expect(await screen.findByText('This job no longer exists.')).toBeInTheDocument();
  await closed();
  expect(navigate).toHaveBeenCalledWith(expect.stringContaining('/jobs'), { replace: true });
});

const PROVIDER = {
  id: 7, name: 'corp-sso', provider_type: 'oidc', enabled: true, priority: 0, display_name: 'Corp SSO', client_id: 'dgp', client_secret: '****',
  issuer_url: 'https://idp.acme.example', scopes: 'openid email profile', extra_config: {}, created_at: '2026-09-01 00:00:00', updated_at: '2026-09-01 00:00:00', version: 'p1',
};
const RULE = { id: 11, provider_id: 7, priority: 0, match_type: 'email_glob', match_field: 'email', match_value: '*@acme.example', group_id: 1, created_at: '', version: 'r1' };

test('R20-2 classic Providers: a delete of a provider that is gone drops the provider and its mapping rules', async () => {
  let providers: unknown[] = [PROVIDER];
  let rules: unknown[] = [RULE];
  http.on('GET', '/_/api/admin/ext-auth/providers', () => json(providers));
  http.on('GET', '/_/api/admin/ext-auth/mappings', () => json(rules));
  http.on('GET', '/_/api/admin/ext-auth/identities', json([]));
  http.on('DELETE', '/_/api/admin/ext-auth/providers/7', () => {
    providers = [];
    rules = [];
    return gone('provider');
  });
  const user = userEvent.setup();
  renderWithQuery(<AuthenticationPanel />);
  await screen.findByDisplayValue('*@acme.example');
  await user.click((await screen.findAllByText('Corp SSO'))[0]);
  await user.click(await screen.findByRole('button', { name: 'Delete' }));
  const dialogs = await screen.findAllByRole('dialog');
  await user.click(within(dialogs[dialogs.length - 1]).getByRole('button', { name: 'Delete Provider' }));
  expect(await screen.findByText('This provider no longer exists.')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByDisplayValue('*@acme.example')).toBeNull());
  expect(screen.queryByText('Corp SSO')).toBeNull();
});

test('R20-7 classic Sessions: a revoke of a session that is gone says so', async () => {
  const row = { id: 's-ci', identity: 'ci-uploader', method: 'admin', ip: null, age_secs: 60, current: false };
  let rows = [{ ...row, id: 's-mine', identity: 'dana', current: true }, row];
  http.on('GET', '/_/api/admin/users', json([CI, DANA]));
  http.on('GET', '/_/api/admin/sessions', () => json({ sessions: rows }));
  http.on('DELETE', '/_/api/admin/sessions/s-ci', () => {
    rows = rows.filter((r) => r.id !== 's-ci');
    return gone('session');
  });
  const user = userEvent.setup();
  renderWithQuery(<SessionsPanel />);
  await user.click(await screen.findByRole('button', { name: 'Sign out session s-ci' }));
  const dialogs = await screen.findAllByRole('dialog');
  await user.click(within(dialogs[dialogs.length - 1]).getByRole('button', { name: 'Sign out' }));
  expect(await screen.findByText('This session no longer exists.')).toBeInTheDocument();
  expect(screen.queryByText('The session is signed out.')).toBeNull();
  await waitFor(() => expect(screen.queryByRole('button', { name: 'Sign out session s-ci' })).toBeNull());
});

test('R20-1 classic Jobs: a removal of a job that is gone closes the drawer and drops the row', async () => {
  const job = { id: 'maintenance:7', job_id: 'maintenance:7', kind: 'delete', name: 'releases', scope: { bucket: 'releases' }, trigger: 'oneoff', status: 'completed', progress: { processed: 3, bytes: 0, failed: 0, skipped: 0 }, origin: 'file-browser', started_at: 1_700_000_000, finished_at: 1_700_000_050, detail: {} };
  let runs: unknown[] = [job];
  http.on('GET', '/_/api/admin/jobs/runs', () => json({ runs }));
  http.on('GET', '/_/api/admin/config/section/storage', json({}));
  http.on('GET', '/_/api/admin/backends', json({ backends: [], default_backend: 'default' }));
  http.on('POST', '/_/api/admin/jobs/maintenance%3A7/delete', () => {
    runs = [];
    return gone('job');
  });
  const user = userEvent.setup();
  renderWithQuery(<JobsPanel />);
  await user.click(await screen.findByRole('button', { name: /More actions for/ }));
  await user.click(await screen.findByText('Remove…'));
  const confirm = await screen.findAllByRole('button', { name: 'Remove' });
  await user.click(confirm[confirm.length - 1]);
  expect(await screen.findByText('This job no longer exists.')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('button', { name: /More actions for/ })).toBeNull());
});

test('R20 classic Backends: a removal of a backend that is gone closes the confirmation, says so and drops the card', async () => {
  const PLAIN = { mode: 'none', has_key: false, key_id: null, shim_active: false };
  const BACKENDS = [
    { name: 'default', backend_type: 'filesystem', path: '/data', has_credentials: false, encryption: PLAIN },
    { name: 'hetzner', backend_type: 's3', endpoint: 'https://fsn1.example', region: 'eu', force_path_style: true, has_credentials: true, encryption: PLAIN },
  ];
  let backends = BACKENDS;
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [], max_delta_ratio: 0.75 }));
  http.on('GET', '/_/api/admin/config/section/advanced', json({}));
  http.on('GET', '/_/api/admin/config/section/storage', json({}));
  http.on('GET', '/_/api/admin/jobs', json({ jobs: [] }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/backends', () => json({ backends, default_backend: 'default' }));
  http.on('DELETE', '/_/api/admin/backends/hetzner', () => {
    backends = [BACKENDS[0]];
    return gone('backend');
  });
  renderWithQuery(<BackendsPanel />);
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'More actions for backend hetzner' }));
  await user.click(await screen.findByText('Remove backend…'));
  await user.click(await screen.findByRole('button', { name: 'Remove backend' }));
  expect(await screen.findByText('This backend no longer exists.')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  await waitFor(() => expect(screen.queryByLabelText('Backend hetzner')).toBeNull());
});
