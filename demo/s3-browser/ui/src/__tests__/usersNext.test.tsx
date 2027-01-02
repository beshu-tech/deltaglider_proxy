import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useRef, type ReactElement, type ReactNode } from 'react';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { useFocusKeeper } from '../kit/focus';
import { ToastProvider } from '../kit/Toast';
import { UserDetail, UsersList } from '../next/UsersPage';
import { json, mockFetch, mockSignInLists } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

// A fixed test value, never a real key.
const SECRET = 'TESTSECRETabcdefghijklmnopqrstuvwxyz0123';
const ENGINEERING = { id: 1, name: 'Engineering', description: '', permissions: [{ id: 5, effect: 'Allow', actions: ['read'], resources: ['*'] }], member_ids: [3], created_at: '', version: 'g1' };
const OPS = { id: 2, name: 'Ops', description: '', permissions: [], member_ids: [], created_at: '', version: 'g2' };
const CI = {
  id: 3,
  name: 'ci-uploader',
  access_key_id: 'AKCIUPLOADER01',
  enabled: true,
  created_at: '2026-12-01 10:00:00',
  permissions: [{ id: 9, effect: 'Allow', actions: ['read', 'write', 'list'], resources: ['releases/firmware/*'] }],
  group_ids: [1],
  version: 'u1',
};
const DANA = { id: 4, name: 'dana', access_key_id: 'AKDANA', enabled: false, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: [] };

let http: ReturnType<typeof mockFetch>;
const navigate = vi.fn();

beforeEach(() => {
  http = mockFetch();
  mockSignInLists(http);
  navigate.mockReset();
  // user-event puts its own clipboard stub on navigator; the copy uses it in a secure context.
  vi.stubGlobal('isSecureContext', true);
  http.on('GET', '/_/api/admin/users', json([CI, DANA]));
  http.on('GET', '/_/api/admin/groups', json([ENGINEERING, OPS]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'releases', creation_date: null, backend_name: 'main' }] }));
});
afterEach(() => vi.unstubAllGlobals());

const screenOf = (ui: ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={navigate}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );

function NewUser({ onClose = vi.fn() }: { onClose?: () => void }) {
  return <UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating onCreatingChange={onClose} />;
}

test('the list: rows are links to the user, with access, groups and status in words', async () => {
  screenOf(<UsersList search="?q=ci" navigate={navigate} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />);
  const link = await screen.findByRole('link', { name: 'ci-uploader' });
  expect(link).toHaveAttribute('href', '/_/admin/access/users/ci-uploader?ui=next');
  const row = link.closest('tr') as HTMLElement;
  expect(row).toHaveTextContent('1 rule');
  expect(row).toHaveTextContent('Engineering');
  expect(row).toHaveTextContent('Enabled');
  // The filter is the URL's; dana does not match it.
  expect(screen.queryByRole('link', { name: 'dana' })).toBeNull();
  expect(screen.getByText('1 of 2 users')).toBeInTheDocument();
});

test('New User: Create User is off until the form is valid; the name says why, with the classic rule', async () => {
  const user = userEvent.setup();
  screenOf(<NewUser />);
  const dialog = await screen.findByRole('dialog', { name: 'New User' });
  const create = within(dialog).getByRole('button', { name: 'Create User' });
  const name = within(dialog).getByRole('textbox', { name: 'Name' });
  expect(name).toHaveFocus();
  expect(create).toBeDisabled();

  await user.type(name, 'ci bot');
  expect(name).toHaveAttribute('aria-invalid', 'true');
  expect(name).toHaveAccessibleDescription('Remove the spaces. Use letters, digits and + = , . @ _ - only');
  expect(create).toBeDisabled();

  await user.clear(name);
  await user.type(name, 'ci-uploader');
  expect(name).toHaveAccessibleDescription('A user with this name exists');

  await user.clear(name);
  await user.type(name, 'release-bot');
  expect(name).toHaveAccessibleDescription('Name is available');
  expect(create).toBeEnabled();

  // Existing keys reveal two fields, and Create waits for them.
  await user.click(within(dialog).getByRole('radio', { name: /Enter existing keys/ }));
  expect(create).toBeDisabled();
  await user.type(within(dialog).getByRole('textbox', { name: 'Access Key ID' }), 'AKRELEASE');
  await user.type(within(dialog).getByLabelText('Secret Access Key'), 'given-secret');
  expect(create).toBeEnabled();
  await user.click(within(dialog).getByRole('radio', { name: /Generate keys/ }));
  expect(within(dialog).queryByRole('textbox', { name: 'Access Key ID' })).toBeNull();
});

async function createReleaseBot(user: ReturnType<typeof userEvent.setup>) {
  http.on('POST', '/_/api/admin/users', json({ id: 7, name: 'release-bot', access_key_id: 'AKRELEASEBOT7Q2X', secret_access_key: SECRET, enabled: true, created_at: '', permissions: [] }, 201));
  http.on('PUT', '/_/api/admin/groups/1', json(ENGINEERING));
  const dialog = await screen.findByRole('dialog', { name: 'New User' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Name' }), 'release-bot');
  await user.selectOptions(within(dialog).getByRole('combobox', { name: 'Group' }), 'Engineering');
  await user.click(within(dialog).getByRole('button', { name: 'Create User' }));
  return screen.findByRole('dialog', { name: 'User Created' });
}

test('Create: one create request and the group add, then the SAME dialog shows the keys, the secret masked', async () => {
  const user = userEvent.setup();
  screenOf(<NewUser />);
  const secretStep = await createReleaseBot(user);
  const post = http.calls.find((c) => c.method === 'POST' && c.path === '/_/api/admin/users');
  expect(post?.body).toEqual({ name: 'release-bot', enabled: true, permissions: [{ id: 0, effect: 'Allow', actions: ['read', 'list'], resources: ['*'] }] });
  expect(http.callsTo('PUT', '/_/api/admin/groups/1').map((c) => c.body)).toEqual([{ add_member_ids: [7] }]);
  expect(screen.getAllByRole('dialog')).toHaveLength(1);
  expect(secretStep).toHaveTextContent('AKRELEASEBOT7Q2X');
  expect(secretStep).toHaveTextContent('Group Engineering (1 rule) and Read only');
  // Masked: the secret is not in the page until Show.
  expect(secretStep).not.toHaveTextContent(SECRET);
  await user.click(within(secretStep).getByRole('button', { name: 'Show Secret Key' }));
  expect(secretStep).toHaveTextContent(SECRET);
  await user.click(within(secretStep).getByRole('button', { name: 'Hide Secret Key' }));
  expect(secretStep).not.toHaveTextContent(SECRET);
});

test('Close with the secret not saved asks once, in place; Esc goes back; then Close closes for good', async () => {
  const user = userEvent.setup();
  const onClose = vi.fn();
  screenOf(<NewUser onClose={onClose} />);
  const secretStep = await createReleaseBot(user);

  await user.click(within(secretStep).getByRole('button', { name: 'Close' }));
  const ask = await screen.findByRole('dialog', { name: 'Close Without the Secret Key?' });
  expect(screen.getAllByRole('dialog')).toHaveLength(1);
  expect(onClose).not.toHaveBeenCalled();
  // Esc is one layer: back to the keys, not out of the dialog.
  await user.keyboard('{Escape}');
  expect(await screen.findByRole('dialog', { name: 'User Created' })).toBe(ask);
  expect(screen.queryByRole('dialog', { name: 'Close Without the Secret Key?' })).toBeNull();
  // Asked once: the next Esc closes.
  await user.keyboard('{Escape}');
  expect(onClose).toHaveBeenCalledTimes(1);
});

test('After a copy, Esc closes at once; the secret step cannot come back', async () => {
  const user = userEvent.setup();
  const onClose = vi.fn();
  const view = screenOf(<NewUser onClose={onClose} />);
  const secretStep = await createReleaseBot(user);
  await user.click(within(secretStep).getByRole('button', { name: 'Copy Both Keys' }));
  await waitFor(async () => expect(await navigator.clipboard.readText()).toBe(`AWS_ACCESS_KEY_ID=AKRELEASEBOT7Q2X\nAWS_SECRET_ACCESS_KEY=${SECRET}\n`));
  await user.keyboard('{Escape}');
  expect(onClose).toHaveBeenCalledTimes(1);

  // The parent closes the dialog; opening New User again is a fresh form, never the keys.
  view.rerender(
    <RouterProvider navigate={navigate}>
      <ToastProvider>
        <UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  view.rerender(
    <RouterProvider navigate={navigate}>
      <ToastProvider>
        <NewUser />
      </ToastProvider>
    </RouterProvider>,
  );
  expect(await screen.findByRole('dialog', { name: 'New User' })).toBeInTheDocument();
  expect(document.body).not.toHaveTextContent('AKRELEASEBOT7Q2X');
});

test('after a create, the secret leaves the page and the mutation cache while the list stays', async () => {
  const user = userEvent.setup();
  const onClose = vi.fn();
  // The same list element before and after: a remount would drop the mutation observer and hide a leak.
  const view = screenOf(<UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating onCreatingChange={onClose} />);
  const secretStep = await createReleaseBot(user);
  await user.click(within(secretStep).getByRole('button', { name: 'Copy Both Keys' }));
  await user.keyboard('{Escape}');
  view.rerender(
    <RouterProvider navigate={navigate}>
      <ToastProvider>
        <UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating={false} onCreatingChange={onClose} />
      </ToastProvider>
    </RouterProvider>,
  );
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  const places = () =>
    `${document.body.innerHTML}${JSON.stringify(view.client.getQueryCache().getAll().map((q) => q.state.data))}${JSON.stringify(view.client.getMutationCache().getAll().map((m) => [m.state.data, m.state.variables]))}`;
  await waitFor(() => expect(places()).not.toContain(SECRET));
});

test('Add Permission Rule: a live sentence, Add Rule off until complete, then one PUT with the rule appended', async () => {
  const user = userEvent.setup();
  http.on('PUT', '/_/api/admin/users/3', json(CI));
  screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Add Permission Rule…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add Permission Rule' });
  const add = within(dialog).getByRole('button', { name: 'Add Rule' });
  expect(add).toBeDisabled();
  expect(dialog).toHaveTextContent('Enter a bucket or prefix and select what the rule allows');

  await user.type(within(dialog).getByRole('textbox', { name: 'Bucket and Prefix' }), 'releases/firmware/widget-3000/*');
  expect(add).toBeDisabled();
  for (const a of ['List', 'Read', 'Write']) await user.click(within(dialog).getByRole('checkbox', { name: new RegExp(`^${a}`) }));
  expect(dialog).toHaveTextContent('ci-uploader can list, read and write under releases/firmware/widget-3000/');
  // Admin needs a whole bucket.
  expect(within(dialog).getByRole('checkbox', { name: /^Admin/ })).toBeDisabled();

  await user.click(within(dialog).getByRole('radio', { name: 'Deny' }));
  expect(dialog).toHaveTextContent('ci-uploader cannot list, read and write under releases/firmware/widget-3000/');
  await user.click(add);
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  const put = http.calls.find((c) => c.method === 'PUT');
  expect(put?.body).toEqual({
    permissions: [
      { id: 0, effect: 'Allow', actions: ['read', 'write', 'list'], resources: ['releases/firmware/*'] },
      { id: 0, effect: 'Deny', actions: ['list', 'read', 'write'], resources: ['releases/firmware/widget-3000/*'] },
    ],
  });
});

test('a pattern the server refuses keeps Add Rule off and says why', async () => {
  const user = userEvent.setup();
  screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Add Permission Rule…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add Permission Rule' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Bucket and Prefix' }), 'releases/*/x');
  await user.click(within(dialog).getByRole('checkbox', { name: /^Read/ }));
  expect(within(dialog).getByRole('button', { name: 'Add Rule' })).toBeDisabled();
  expect(within(dialog).getByRole('textbox', { name: 'Bucket and Prefix' })).toHaveAccessibleDescription(/in the middle of the pattern/);
});

test('Enabled applies at once; a refusal puts the switch back and offers Retry', async () => {
  const user = userEvent.setup();
  http.on('PUT', '/_/api/admin/users/3', json({ error: 'database is locked' }, 500));
  screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  const sw = await screen.findByRole('switch', { name: /Enabled/ });
  expect(sw).toBeChecked();
  await user.click(sw);
  expect(await screen.findByRole('button', { name: 'Retry' })).toBeInTheDocument();
  expect(sw).toBeChecked();
  expect(http.calls.find((c) => c.method === 'PUT')?.body).toEqual({ enabled: false });
});

test('Remove from a group applies at once; Undo adds the membership again', async () => {
  const user = userEvent.setup();
  http.on('PUT', '/_/api/admin/groups/1', json(ENGINEERING));
  screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Remove From Engineering' }));
  expect(await screen.findByText('ci-uploader removed from Engineering')).toBeInTheDocument();
  expect(http.calls.find((c) => c.method === 'PUT')?.body).toEqual({ remove_member_ids: [3] });
  await user.click(screen.getByRole('button', { name: 'Undo' }));
  await waitFor(() => expect(http.callsTo('PUT', '/_/api/admin/groups/1')).toHaveLength(2));
  expect(http.callsTo('PUT', '/_/api/admin/groups/1')[1].body).toEqual({ add_member_ids: [3] });
});

test('declarative IAM: read-only, with a banner and no write controls', async () => {
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'declarative', env_overrides: [] }));
  screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  expect(await screen.findByText('Read-only: the YAML configuration owns users.')).toBeInTheDocument();
  expect(screen.getByRole('switch', { name: /Enabled/ })).toBeDisabled();
  for (const name of ['Rotate Secret Key…', 'Add Permission Rule…', 'Add to Group…', 'Delete User…']) {
    expect(screen.queryByRole('button', { name })).toBeNull();
  }
});

test('Ctrl+Z runs the Undo of the last removal, outside text fields', async () => {
  const user = userEvent.setup();
  http.on('PUT', '/_/api/admin/groups/1', json(ENGINEERING));
  screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Remove From Engineering' }));
  await screen.findByText('ci-uploader removed from Engineering');
  await user.keyboard('{Control>}z{/Control}');
  await waitFor(() => expect(http.callsTo('PUT', '/_/api/admin/groups/1')).toHaveLength(2));
});

// s3:prefix "" means "list from the bucket root"; the dialog must never drop it.
const LISTER = (prefixes: string[]) => ({
  ...CI,
  permissions: [{ id: 9, effect: 'Allow', actions: ['list'], resources: ['releases'], conditions: { StringLike: { 's3:prefix': prefixes } } }],
});

async function editListPrefixes(prefixes: string[]) {
  const user = userEvent.setup();
  http.on('GET', '/_/api/admin/users', json([LISTER(prefixes), DANA]));
  http.on('PUT', '/_/api/admin/users/3', json(LISTER(prefixes)));
  screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: /releases/ }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Permission Rule' });
  await user.click(within(dialog).getByRole('button', { name: /Conditions/ }));
  return { user, dialog };
}

const sentRules = () => (http.calls.find((c) => c.method === 'PUT')?.body as { permissions: unknown[] }).permissions;

test('rule dialog: the bucket-root list prefix shows as its own named item', async () => {
  const { dialog } = await editListPrefixes(['', 'releases/']);
  expect(within(dialog).getByRole('switch', { name: /List the Bucket Root/ })).toBeChecked();
  expect(within(dialog).getAllByRole('textbox', { name: /^List Prefix/ }).map((f) => (f as HTMLInputElement).value)).toEqual(['releases/']);
});

test('rule dialog: the bucket-root list prefix survives an edit of the other prefixes', async () => {
  const { user, dialog } = await editListPrefixes(['', 'releases/']);
  await user.type(within(dialog).getAllByRole('textbox', { name: /^List Prefix/ })[0], 'x');
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(http.calls.some((c) => c.method === 'PUT')).toBe(true));
  expect(sentRules()).toEqual([{ id: 0, effect: 'Allow', actions: ['list'], resources: ['releases'], conditions: { StringLike: { 's3:prefix': ['', 'releases/x'] } } }]);
});

test('rule dialog: a root-only list prefix survives typing a prefix and deleting it again', async () => {
  const { user, dialog } = await editListPrefixes(['']);
  const field = within(dialog).getAllByRole('textbox', { name: /^List Prefix/ })[0];
  await user.type(field, 'a');
  await user.clear(field);
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(http.calls.some((c) => c.method === 'PUT')).toBe(true));
  expect(sentRules()).toEqual([{ id: 0, effect: 'Allow', actions: ['list'], resources: ['releases'], conditions: { StringLike: { 's3:prefix': [''] } } }]);
});

test('rule dialog: Save of an untouched rule sends the same rule', async () => {
  const rule = { id: 9, effect: 'Deny', actions: ['read', 'list'], resources: ['releases/*', 'downloads'], conditions: { StringLike: { 's3:prefix': ['', 'b/', 'a/'] }, IpAddress: { 'aws:SourceIp': ['10.0.0.0/8'] }, StringNotLike: { 's3:prefix': ['secret/*'] } } };
  const user = userEvent.setup();
  http.on('GET', '/_/api/admin/users', json([{ ...CI, permissions: [rule] }, DANA]));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [{ name: 'releases', creation_date: null, backend_name: 'main' }, { name: 'downloads', creation_date: null, backend_name: 'main' }] }));
  http.on('PUT', '/_/api/admin/users/3', json(CI));
  screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: /releases/ }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Permission Rule' });
  await user.click(within(dialog).getByRole('button', { name: /Conditions/ }));
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(http.calls.some((c) => c.method === 'PUT')).toBe(true));
  expect(sentRules()).toEqual([{ ...rule, id: 0 }]);
});

// The list can refetch while a rule dialog is open: the dialog acts on the rule it opened, found by content.
const RULE_A = { id: 21, effect: 'Allow', actions: ['read'], resources: ['releases/*'] };
const RULE_B = { id: 22, effect: 'Allow', actions: ['list'], resources: ['downloads'] };
const RULE_X = { id: 23, effect: 'Deny', actions: ['delete'], resources: ['releases/*'] };

async function openRuleB() {
  const user = userEvent.setup();
  http.on('GET', '/_/api/admin/users', json([{ ...CI, permissions: [RULE_A, RULE_B] }, DANA]));
  http.on('PUT', '/_/api/admin/users/3', json(CI));
  const view = screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: /downloads/ }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Permission Rule' });
  return { user, dialog, refetchWith: async (perms: unknown[]) => {
    http.on('GET', '/_/api/admin/users', json([{ ...CI, permissions: perms }, DANA]));
    await view.client.refetchQueries();
  } };
}

/** The rules of ci-uploader as the server keeps them: a PUT with a stale If-Match is refused. */
function storedRules(perms: unknown[]) {
  const s = { row: { ...CI, permissions: perms, version: 'u1' } as Record<string, unknown>, n: 1 };
  http.on('GET', '/_/api/admin/users', () => json([s.row, DANA]));
  http.on('PUT', '/_/api/admin/users/3', (req) => () => {
    if (req.headers['if-match'] !== `"${String(s.row.version)}"`) return json({ error: 'stale_version', message: 'changed' }, 409);
    s.row = { ...s.row, ...(req.body as object), version: `u${++s.n}` };
    return json(s.row);
  });
  return { s, other: (next: unknown[]) => { s.row = { ...s.row, permissions: next, version: `x${++s.n}` }; } };
}

test('rule dialog: a Save that a change by another admin refused rebases on the stored rules; the next Save changes the rule it opened', async () => {
  const user = userEvent.setup();
  const store = storedRules([RULE_A, RULE_B]);
  screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: /downloads/ }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Permission Rule' });
  store.other([RULE_X, RULE_A, RULE_B]);
  await user.click(within(dialog).getByRole('checkbox', { name: /^Read/ }));
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await within(dialog).findByText(/Your changes are kept: save again/)).toBeInTheDocument();
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(store.s.row.permissions).toEqual([
    { ...RULE_X, id: 0 },
    { ...RULE_A, id: 0 },
    { ...RULE_B, id: 0, actions: ['list', 'read'] },
  ]));
});

test('rule dialog: Remove after a refetch removes the rule it opened', async () => {
  const { user, dialog, refetchWith } = await openRuleB();
  await refetchWith([RULE_X, RULE_A, RULE_B]);
  await user.click(within(dialog).getByRole('button', { name: 'Remove Rule' }));
  await waitFor(() => expect(http.calls.some((c) => c.method === 'PUT')).toBe(true));
  expect(sentRules()).toEqual([{ ...RULE_X, id: 0 }, { ...RULE_A, id: 0 }]);
});

test('R57-4 Add Rule after another admin changed the user says what works: press Add Rule again; the second press adds to the current rules', async () => {
  const user = userEvent.setup();
  const store = storedRules([RULE_A, RULE_B]);
  screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Add Permission Rule…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add Permission Rule' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Bucket and Prefix' }), 'releases/*');
  await user.click(within(dialog).getByRole('checkbox', { name: /^Read/ }));
  store.other([RULE_A]);
  await user.click(within(dialog).getByRole('button', { name: 'Add Rule' }));
  expect(await within(dialog).findByText(/Press Add Rule again to save it with the current rules/)).toBeInTheDocument();
  expect(within(dialog).queryByText(/Reload it/)).toBeNull();
  await user.click(within(dialog).getByRole('button', { name: 'Add Rule' }));
  await waitFor(() => expect(http.callsTo('PUT', '/_/api/admin/users/3')).toHaveLength(2));
  expect((store.s.row.permissions as unknown[]).length).toBe(2);
  await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Add Permission Rule' })).toBeNull());
});

test('R56-1 rule dialog: when another admin removed the opened rule, Save closes the dialog, names the removal and reads the users again', async () => {
  const user = userEvent.setup();
  const store = storedRules([RULE_A, RULE_B]);
  screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: /downloads/ }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Permission Rule' });
  store.other([RULE_A]);
  const reads = () => http.callsTo('GET', '/_/api/admin/users').length;
  const before = reads();
  await user.click(within(dialog).getByRole('checkbox', { name: /^Read/ }));
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await screen.findByText('The rule was removed by another admin, so nothing was saved')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Edit Permission Rule' })).toBeNull());
  await waitFor(() => expect(reads()).toBeGreaterThan(before));
  expect(store.s.row.permissions).toEqual([RULE_A]);
  expect(http.callsTo('PUT', '/_/api/admin/users/3')).toHaveLength(1);
});

test('R56-1 rule dialog: when another admin removed the opened rule, Remove Rule names the removal, not a changed user', async () => {
  const user = userEvent.setup();
  const store = storedRules([RULE_A, RULE_B]);
  screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: /downloads/ }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Permission Rule' });
  store.other([RULE_A]);
  await user.click(within(dialog).getByRole('button', { name: 'Remove Rule' }));
  expect(await screen.findByText('The rule was removed by another admin, so nothing was saved')).toBeInTheDocument();
  expect(screen.queryByText(/The user changed after you loaded it/)).toBeNull();
  expect(store.s.row.permissions).toEqual([RULE_A]);
});

test('Remove Rule applies at once; Undo writes the rules back while they are still the ones the removal left', async () => {
  const { user, dialog } = await openRuleB();
  http.on('PUT', '/_/api/admin/users/3', () => {
    http.on('GET', '/_/api/admin/users', json([{ ...CI, permissions: [RULE_A] }, DANA]));
    return json(CI);
  });
  await user.click(within(dialog).getByRole('button', { name: 'Remove Rule' }));
  await user.click(await screen.findByRole('button', { name: 'Undo' }));
  expect(await screen.findByText('Permission rule restored')).toBeInTheDocument();
  const puts = http.callsTo('PUT', '/_/api/admin/users/3').map((c) => c.body);
  expect(puts).toEqual([{ permissions: [{ ...RULE_A, id: 0 }] }, { permissions: [{ ...RULE_A, id: 0 }, { ...RULE_B, id: 0 }] }]);
});

test('Undo of a rule removal writes nothing when the rules changed since the removal', async () => {
  const { user, dialog } = await openRuleB();
  http.on('PUT', '/_/api/admin/users/3', () => {
    http.on('GET', '/_/api/admin/users', json([{ ...CI, permissions: [RULE_A, RULE_X] }, DANA]));
    return json(CI);
  });
  await user.click(within(dialog).getByRole('button', { name: 'Remove Rule' }));
  await user.click(await screen.findByRole('button', { name: 'Undo' }));
  expect(await screen.findByText('The rules changed since the removal, so nothing was restored')).toBeInTheDocument();
  expect(http.callsTo('PUT', '/_/api/admin/users/3')).toHaveLength(1);
});

test('Remove Rule fails; the page then switches the user off; Retry sends the user held at the press, follows the switch and removes the rule', async () => {
  const store = storedRules([RULE_A, RULE_B]);
  let fail = true;
  http.on('PUT', '/_/api/admin/users/3', (req) => () => {
    if (fail) {
      fail = false;
      return json({ error: 'database is locked' }, 500);
    }
    if (req.headers['if-match'] !== `"${String(store.s.row.version)}"`) return json({ error: 'stale_version', message: 'changed' }, 409);
    store.s.row = { ...store.s.row, ...(req.body as object), version: `u${++store.s.n}` };
    return json(store.s.row);
  });
  const user = userEvent.setup();
  screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: /downloads/ }));
  await user.click(within(await screen.findByRole('dialog', { name: 'Edit Permission Rule' })).getByRole('button', { name: 'Remove Rule' }));
  const retry = await screen.findByRole('button', { name: 'Retry' });
  await user.click(screen.getByRole('switch', { name: /Enabled/ }));
  await waitFor(() => expect(store.s.row.enabled).toBe(false));
  await user.click(retry);
  await waitFor(() => expect(store.s.row.permissions).toEqual([{ ...RULE_A, id: 0 }]));
  expect(store.s.row.enabled).toBe(false);
  expect(http.callsTo('PUT', '/_/api/admin/users/3').map((c) => c.headers['if-match'])).toEqual(['"u1"', '"u1"', '"u2"']);
});

test('Enter existing keys: the secret step has no one-time warning and closes at once', async () => {
  const user = userEvent.setup();
  const onClose = vi.fn();
  http.on('POST', '/_/api/admin/users', json({ id: 8, name: 'given-bot', access_key_id: 'AKGIVEN', secret_access_key: 'given-secret', enabled: true, created_at: '', permissions: [] }, 201));
  screenOf(<NewUser onClose={onClose} />);
  const dialog = await screen.findByRole('dialog', { name: 'New User' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Name' }), 'given-bot');
  await user.click(within(dialog).getByRole('radio', { name: /Enter existing keys/ }));
  await user.type(within(dialog).getByRole('textbox', { name: 'Access Key ID' }), 'AKGIVEN');
  await user.type(within(dialog).getByLabelText('Secret Access Key'), 'given-secret');
  await user.click(within(dialog).getByRole('button', { name: 'Create User' }));
  const secretStep = await screen.findByRole('dialog', { name: 'User Created' });
  expect(secretStep).not.toHaveTextContent('shows only now');
  expect(secretStep).not.toHaveTextContent('cannot be shown again');
  await user.click(within(secretStep).getByRole('button', { name: 'Close' }));
  expect(screen.queryByRole('dialog', { name: 'Close Without the Secret Key?' })).toBeNull();
  expect(onClose).toHaveBeenCalledTimes(1);
});

/** The Settings main region: it keeps focus off <body> when a row goes. */
function Kept({ children }: { children: ReactNode }) {
  const root = useRef<HTMLDivElement>(null);
  useFocusKeeper(root);
  return <div ref={root}>{children}</div>;
}

test('Delete User from the row menu: focus goes to the next row, not to the page body', async () => {
  const user = userEvent.setup();
  let deleted = false;
  http.on('GET', '/_/api/admin/users', () => json(deleted ? [DANA] : [CI, DANA]));
  http.on('DELETE', '/_/api/admin/users/3', () => {
    deleted = true;
    return new Response(null, { status: 204 });
  });
  screenOf(
    <Kept>
      <UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />
    </Kept>,
  );
  await user.click(await screen.findByRole('button', { name: 'ci-uploader Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Delete User…' }));
  await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Delete User' }));
  await waitFor(() => expect(screen.queryByRole('link', { name: 'ci-uploader' })).toBeNull());
  await waitFor(() => expect(screen.getByRole('button', { name: 'dana Menu' })).toHaveFocus());
});

test('Delete User of the signed-in user: the dialog says why, and nothing offers Retry (UX r9 #15)', async () => {
  const user = userEvent.setup();
  http.on('DELETE', '/_/api/admin/users/3', json({ error: 'own_identity', message: 'You cannot delete ci-uploader: you are signed in as this user' }, 409));
  screenOf(<UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'ci-uploader Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Delete User…' }));
  await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Delete User' }));
  expect(await screen.findByText(/You cannot delete ci-uploader: you are signed in as this user/)).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
});

test('a user the server does not know: the not-found state is the page h1', async () => {
  screenOf(<UserDetail name="gone" navigate={navigate} onSessionExpired={vi.fn()} />);
  expect(await screen.findByRole('heading', { level: 1, name: 'No User Named “gone”' })).toBeInTheDocument();
});

const ifMatch = (method: string) => http.callsTo(method, '/_/api/admin/users/3').map((c) => c.headers['if-match']);

test('rules: a save, a removal and its Undo each send the version of the rules they were made from', async () => {
  const user = userEvent.setup();
  let stored = { ...CI, permissions: [RULE_A, RULE_B], version: 'u1' };
  http.on('GET', '/_/api/admin/users', () => json([stored, DANA]));
  http.on('PUT', '/_/api/admin/users/3', (req) => () => {
    stored = { ...stored, ...(req.body as object), version: `u${Number(stored.version.slice(1)) + 1}` };
    return json(stored);
  });
  screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: /downloads/ }));
  let dialog = await screen.findByRole('dialog', { name: 'Edit Permission Rule' });
  await user.click(within(dialog).getByRole('checkbox', { name: /^Read/ }));
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  await user.click(await screen.findByRole('button', { name: /downloads/ }));
  dialog = await screen.findByRole('dialog', { name: 'Edit Permission Rule' });
  await user.click(within(dialog).getByRole('button', { name: 'Remove Rule' }));
  await user.click(await screen.findByRole('button', { name: 'Undo' }));
  expect(await screen.findByText('Permission rule restored')).toBeInTheDocument();
  expect(ifMatch('PUT')).toEqual(['"u1"', '"u2"', '"u3"']);
});

test('Rotate Secret Key and Delete User send the version of the page; the new secret stays out of the list cache', async () => {
  const user = userEvent.setup();
  http.on('GET', '/_/api/admin/users', json([{ ...CI, version: 'u1' }, DANA]));
  http.on('PUT', '/_/api/admin/users/3', json({ ...CI, version: 'u2', secret_access_key: 'fresh-secret' }));
  http.on('DELETE', '/_/api/admin/users/3', () => new Response(null, { status: 204 }));
  const { client } = screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Delete User…' }));
  await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Delete User' }));
  await waitFor(() => expect(ifMatch('DELETE')).toEqual(['"u1"']));
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  await user.click(await screen.findByRole('button', { name: 'Rotate Secret Key…' }));
  const cached = vi.spyOn(client, 'setQueryData');
  await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Rotate Secret Key' }));
  await screen.findByRole('dialog', { name: 'Secret Key Rotated' });
  expect(ifMatch('PUT')).toEqual(['"u1"']);
  const kept = JSON.stringify(cached.mock.results.map((r) => r.value));
  expect(kept).toContain('"u2"');
  expect(kept).not.toContain('fresh-secret');
});

test('the list: a user whose secret cannot sign shows "Needs a new secret" as its status', async () => {
  http.on('GET', '/_/api/admin/users', json([CI, { ...DANA, needs_new_secret: true }]));
  screenOf(<UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />);
  const row = (await screen.findByRole('link', { name: 'dana' })).closest('tr') as HTMLElement;
  expect(row).toHaveTextContent('Needs a new secret');
  expect(row).not.toHaveTextContent('Disabled');
  const ci = screen.getByRole('link', { name: 'ci-uploader' }).closest('tr') as HTMLElement;
  expect(ci).not.toHaveTextContent('Needs a new secret');
});

test('on a phone the status sits under the name, not in a column of its own (R3-30)', async () => {
  const before = window.innerWidth;
  Object.defineProperty(window, 'innerWidth', { configurable: true, value: 320 });
  try {
    screenOf(<UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />);
    await screen.findByText('ci-uploader');
    expect(screen.queryByRole('columnheader', { name: 'Status' })).toBeNull();
    expect(screen.getByText('Enabled')).toBeInTheDocument();
    expect(screen.getByText('Disabled')).toBeInTheDocument();
  } finally {
    Object.defineProperty(window, 'innerWidth', { configurable: true, value: before });
  }
});

test('R63-3 the list: the Groups column names the groups a mapping rule gives', async () => {
  http.on('GET', '/_/api/admin/users', json([CI, { ...DANA, enabled: true, mapped_group_ids: [2] }]));
  screenOf(<UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />);
  const row = (await screen.findByRole('link', { name: 'dana' })).closest('tr') as HTMLElement;
  expect(row).toHaveTextContent('Ops (mapping rule)');
});

const STAND_IN = { ...DANA, id: 5, name: 'dup-a', enabled: true, access_key_id: 'DISABLED-DUPLICATE-1a5e0123456789ab', version: 's1' };

test('R63-5 a user with a stand-in key: the list and the user page say that its key signs nothing', async () => {
  http.on('GET', '/_/api/admin/users', json([CI, STAND_IN]));
  screenOf(<UsersList search="" navigate={navigate} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />);
  const row = (await screen.findByRole('link', { name: 'dup-a' })).closest('tr') as HTMLElement;
  expect(row).toHaveTextContent('Key signs nothing');
  expect(row).not.toHaveTextContent('Enabled');
  expect(screen.getByRole('link', { name: 'ci-uploader' }).closest('tr')).not.toHaveTextContent('Key signs nothing');
});

test('R63-5 the user page of a stand-in key says why and that a rotation fixes it', async () => {
  http.on('GET', '/_/api/admin/users', json([CI, STAND_IN]));
  screenOf(<UserDetail name="dup-a" navigate={navigate} onSessionExpired={vi.fn()} />);
  expect(await screen.findByText(/This access key signs nothing: a config sync gave the same key to another user\. Give the user a new secret key, and the proxy gives it a new access key ID too/)).toBeInTheDocument();
});

test('R63-10 Rotate says what happens to the access key ID, and the result names a new one', async () => {
  const user = userEvent.setup();
  http.on('GET', '/_/api/admin/users', json([CI, STAND_IN]));
  http.on('PUT', '/_/api/admin/users/5', json({ ...STAND_IN, access_key_id: 'AKNEWKEY00000000001', version: 's2', secret_access_key: 'fresh-secret' }));
  screenOf(<UserDetail name="dup-a" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Rotate Secret Key…' }));
  expect(screen.getByRole('alertdialog')).toHaveTextContent('The user gets a new access key ID and a new secret key');
  await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Rotate Secret Key' }));
  const done = await screen.findByRole('dialog', { name: 'Keys Rotated' });
  expect(done).toHaveTextContent('The access key ID is new too');
});

test('R63-10 a normal rotation says that the access key ID stays', async () => {
  const user = userEvent.setup();
  screenOf(<UserDetail name="ci-uploader" navigate={navigate} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Rotate Secret Key…' }));
  expect(screen.getByRole('alertdialog')).toHaveTextContent('The access key ID stays');
});
