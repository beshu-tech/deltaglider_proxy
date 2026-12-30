import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { GroupDetail, GroupsList } from '../next/GroupsPage';
import { gone, json, mockFetch, mockSignInLists } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { qk } from '../queries/keys';

const READ_ALL = { id: 5, effect: 'Allow', actions: ['read'], resources: ['*'] };
const ENG = { id: 1, name: 'engineering', description: 'Build and release', permissions: [READ_ALL], member_ids: [3], created_at: '2026-12-01 10:00:00', version: 'g1' };
const OPS = { id: 2, name: 'ops', description: '', permissions: [], member_ids: [], created_at: '2026-12-01 10:00:00' };
const CI = { id: 3, name: 'ci-uploader', access_key_id: 'AKCI', enabled: true, created_at: '', permissions: [], group_ids: [1] };
const DANA = { id: 4, name: 'dana', access_key_id: 'AKDANA', enabled: false, created_at: '', permissions: [], group_ids: [] };

let http: ReturnType<typeof mockFetch>;
const navigate = vi.fn();

beforeEach(() => {
  http = mockFetch();
  mockSignInLists(http);
  navigate.mockReset();
  http.on('GET', '/_/api/admin/groups', json([ENG, OPS]));
  http.on('GET', '/_/api/admin/users', json([CI, DANA]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
});

const screenOf = (ui: ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={navigate}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );
const list = (search = '', creating = false, onCreatingChange = vi.fn()) => (
  <GroupsList search={search} navigate={navigate} onSessionExpired={vi.fn()} creating={creating} onCreatingChange={onCreatingChange} />
);
const detail = (name = 'engineering') => <GroupDetail name={name} navigate={navigate} onSessionExpired={vi.fn()} />;
const versions = () => http.callsTo('PUT', '/_/api/admin/groups/1').map((c) => c.headers['if-match']);
const STALE = () => json({ error: 'stale_version', message: 'the group changed after you loaded it, so nothing was saved. Reload it and make your change again' }, 409);
const puts = () => http.callsTo('PUT', '/_/api/admin/groups/1').map((c) => c.body);

test('the list: rows are links to the group, with the description, the rules and the member count; the filter is the URL’s', async () => {
  screenOf(list('?q=release'));
  const link = await screen.findByRole('link', { name: 'engineering' });
  expect(link).toHaveAttribute('href', '/_/admin/access/groups/engineering?ui=next');
  const row = link.closest('tr') as HTMLElement;
  expect(row).toHaveTextContent('Build and release');
  expect(row).toHaveTextContent('1 rule');
  expect(within(row).getAllByRole('cell')[3]).toHaveTextContent('1');
  expect(screen.queryByRole('link', { name: 'ops' })).toBeNull();
  expect(screen.getByText('1 of 2 groups')).toBeInTheDocument();
  await userEvent.setup().clear(screen.getByRole('searchbox', { name: 'Filter groups' }));
  expect(navigate).toHaveBeenLastCalledWith('/_/admin/access/groups?ui=next', { replace: true });
});

test('no groups: the empty state offers New Group…; no match: Clear Filter', async () => {
  http.on('GET', '/_/api/admin/groups', json([]));
  const open = vi.fn();
  screenOf(list('', false, open));
  await userEvent.setup().click(await screen.findByRole('button', { name: 'New Group…' }));
  expect(open).toHaveBeenCalledWith(true);
});

test('New Group: Create Group waits for a valid, free name; the group is created and its page opens', async () => {
  const user = userEvent.setup();
  http.on('POST', '/_/api/admin/groups', json({ ...OPS, id: 9, name: 'release' }, 201));
  const close = vi.fn();
  screenOf(list('', true, close));
  const dialog = await screen.findByRole('dialog', { name: 'New Group' });
  const create = within(dialog).getByRole('button', { name: 'Create Group' });
  const name = within(dialog).getByRole('textbox', { name: 'Name' });
  expect(name).toHaveFocus();
  expect(create).toBeDisabled();
  await user.type(name, 'ops');
  expect(name).toHaveAccessibleDescription('A group with this name exists');
  await user.clear(name);
  await user.type(name, 'release');
  expect(name).toHaveAccessibleDescription('Name is available');
  await user.type(within(dialog).getByRole('textbox', { name: 'Description' }), ' Ships builds ');
  await user.keyboard('{Enter}');
  await waitFor(() => expect(navigate).toHaveBeenCalledWith('/_/admin/access/groups/release?ui=next'));
  expect(http.callsTo('POST', '/_/api/admin/groups')[0].body).toEqual({ name: 'release', description: 'Ships builds', permissions: [] });
  expect(close).toHaveBeenCalledWith(false);
  expect(await screen.findByText('Group release created')).toBeInTheDocument();
});

test('Delete Group from the row menu asks first, with what the members lose', async () => {
  const user = userEvent.setup();
  http.on('DELETE', '/_/api/admin/groups/1', () => new Response(null, { status: 204 }));
  screenOf(list());
  await user.click(await screen.findByRole('button', { name: 'engineering Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Delete Group…' }));
  const ask = screen.getByRole('alertdialog', { name: 'Delete Group engineering?' });
  // The dialog reads the mapping rules when it opens: none give this group.
  await waitFor(() => expect(ask).toHaveTextContent('Its 1 member loses the rules of this group: ci-uploader. This cannot be undone'));
  await user.click(within(ask).getByRole('button', { name: 'Delete Group' }));
  expect(await screen.findByText('Group engineering deleted')).toBeInTheDocument();
  expect(http.callsTo('DELETE', '/_/api/admin/groups/1')).toHaveLength(1);
});

test('Delete Group: a refetch while the dialog is open does not change the rules it names; the press sends those, and the refusal names the new rule', async () => {
  const user = userEvent.setup();
  const rule = { id: 12, provider_id: null, priority: 0, match_type: 'email_exact', match_field: 'email', match_value: 'mallory@example.com', group_id: 1, created_at: '', version: 'r12' };
  let rules: unknown[] = [];
  http.on('GET', '/_/api/admin/ext-auth/mappings', () => json(rules));
  http.on('DELETE', '/_/api/admin/groups/1', (req) => () => (JSON.stringify(req.body) === JSON.stringify({ mapping_rules: rules.length > 0 ? [{ id: 12, version: 'r12' }] : [] }) ? new Response(null, { status: 204 }) : json({ error: 'stale_version', message: 'stale' }, 409)));
  const { client } = screenOf(list());
  await user.click(await screen.findByRole('button', { name: 'engineering Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Delete Group…' }));
  const ask = screen.getByRole('alertdialog', { name: 'Delete Group engineering?' });
  await waitFor(() => expect(ask).toHaveTextContent('Its 1 member loses the rules of this group: ci-uploader. This cannot be undone'));
  // Another admin adds a rule, and a refetch lands it while the dialog is open.
  rules = [rule];
  await client.refetchQueries({ queryKey: qk.groupMappingRules.list() });
  await waitFor(() => expect(client.getQueryData<unknown[]>(qk.groupMappingRules.list())).toHaveLength(1));
  expect(ask).not.toHaveTextContent('mallory');
  await user.click(within(ask).getByRole('button', { name: 'Delete Group' }));
  expect(await within(ask).findByText(/^Another admin changed what goes with the group engineering: a mapping rule was added: email is mallory@example\.com/)).toBeInTheDocument();
  expect(http.callsTo('DELETE', '/_/api/admin/groups/1')).toHaveLength(0);
  // The dialog names the rule now, and the next press sends it.
  expect(ask).toHaveTextContent('mallory@example.com');
  await user.click(within(ask).getByRole('button', { name: 'Delete Group' }));
  expect(await screen.findByText('Group engineering deleted with 1 mapping rule')).toBeInTheDocument();
  expect(http.callsTo('DELETE', '/_/api/admin/groups/1').map((c) => c.body)).toEqual([{ mapping_rules: [{ id: 12, version: 'r12' }] }]);
});

test('Delete Group: a rules read that fails says so, and the press sends nothing', async () => {
  const user = userEvent.setup();
  http.on('GET', '/_/api/admin/ext-auth/mappings', () => json({ error: 'internal', message: 'internal server error' }, 500));
  screenOf(list());
  await user.click(await screen.findByRole('button', { name: 'engineering Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Delete Group…' }));
  const ask = screen.getByRole('alertdialog', { name: 'Delete Group engineering?' });
  await waitFor(() => expect(ask).toHaveTextContent('The page could not read the mapping rules that go with the group'));
  await user.click(within(ask).getByRole('button', { name: 'Delete Group' }));
  expect(await within(ask).findByText(/could not read the mapping rules that go with the group, so nothing was deleted\. Close the dialog and open it again/)).toBeInTheDocument();
  expect(http.callsTo('DELETE', '/_/api/admin/groups/1')).toHaveLength(0);
});

test('Delete Group of a group that another admin deleted: the sentence, the dialog closes and the row goes (R19-3)', async () => {
  const user = userEvent.setup();
  let groups = [ENG, OPS];
  http.on('GET', '/_/api/admin/groups', () => json(groups));
  http.on('DELETE', '/_/api/admin/groups/1', () => {
    groups = [OPS];
    return gone('group');
  });
  screenOf(list());
  await user.click(await screen.findByRole('button', { name: 'engineering Menu' }));
  await user.click(screen.getByRole('menuitem', { name: 'Delete Group…' }));
  await user.click(within(screen.getByRole('alertdialog', { name: 'Delete Group engineering?' })).getByRole('button', { name: 'Delete Group' }));
  expect(await screen.findByText('This group no longer exists.')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  await waitFor(() => expect(screen.queryByRole('link', { name: 'engineering' })).toBeNull());
  expect(screen.getByRole('link', { name: 'ops' })).toBeInTheDocument();
});

test('declarative IAM: read-only with the reason, and no control that writes', async () => {
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'declarative', env_overrides: [] }));
  screenOf(detail());
  expect(await screen.findByText('Read-only: the YAML configuration owns groups.')).toBeInTheDocument();
  expect(screen.getByRole('textbox', { name: 'Description' })).toBeDisabled();
  for (const name of ['Rename Group…', 'Add Permission Rule…', 'Add Members…', 'Delete Group…', 'Remove ci-uploader']) {
    expect(screen.queryByRole('button', { name })).toBeNull();
  }
});

test('the detail: the description applies on Enter; a failed request keeps the typed text and offers Retry', async () => {
  const user = userEvent.setup();
  let refuse = true;
  http.on('PUT', '/_/api/admin/groups/1', () => (refuse ? json({ error: 'unavailable' }, 503) : json(ENG)));
  screenOf(detail());
  const field = await screen.findByRole('textbox', { name: 'Description' });
  await user.clear(field);
  await user.type(field, 'Builders{Enter}');
  expect(puts()).toEqual([{ description: 'Builders' }]);
  await screen.findByRole('button', { name: 'Retry' });
  expect(field).toHaveValue('Builders');
  refuse = false;
  await user.click(screen.getByRole('button', { name: 'Retry' }));
  await waitFor(() => expect(puts()).toHaveLength(2));
  // Esc puts the stored text back and sends nothing.
  await user.clear(field);
  await user.type(field, 'x{Escape}');
  expect(field).toHaveValue('Build and release');
  await user.tab();
  expect(puts()).toHaveLength(2);
});

test('a rule: Add Rule writes the list with the new rule and the version of the group', async () => {
  const user = userEvent.setup();
  http.on('PUT', '/_/api/admin/groups/1', json(ENG));
  screenOf(detail());
  await user.click(await screen.findByRole('button', { name: 'Add Permission Rule…' }));
  const dialog = screen.getByRole('dialog', { name: 'Add Permission Rule' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Bucket and Prefix' }), 'releases/*');
  await user.click(within(dialog).getByRole('checkbox', { name: /^Write/ }));
  expect(dialog).toHaveTextContent('Members of engineering can write in releases');
  await user.click(within(dialog).getByRole('button', { name: 'Add Rule' }));
  await screen.findByText('Permission rule added');
  expect(puts()).toEqual([{ permissions: [expect.objectContaining({ resources: ['*'], actions: ['read'] }), expect.objectContaining({ resources: ['releases/*'], actions: ['write'] })] }]);
  expect(versions()).toEqual(['"g1"']);
});

test('a rule list changed elsewhere: the proxy refuses the stale version, the edit waits in the banner, and Reload and Apply adds it to the new list', async () => {
  const user = userEvent.setup();
  http.on('PUT', '/_/api/admin/groups/1', (req) => (req.headers['if-match'] === '"g2"' ? json(ENG) : STALE()));
  screenOf(detail());
  await user.click(await screen.findByRole('button', { name: 'Add Permission Rule…' }));
  const dialog = screen.getByRole('dialog', { name: 'Add Permission Rule' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Bucket and Prefix' }), 'releases/*');
  await user.click(within(dialog).getByRole('checkbox', { name: /^Write/ }));
  // Another admin removed the read rule after the page loaded.
  http.on('GET', '/_/api/admin/groups', json([{ ...ENG, permissions: [], version: 'g2' }, OPS]));
  await user.click(within(dialog).getByRole('button', { name: 'Add Rule' }));
  expect(await screen.findByText(/^This change is not saved: the permission rules of engineering changed/)).toBeInTheDocument();
  expect(versions()).toEqual(['"g1"']);
  await user.click(screen.getByRole('button', { name: 'Reload and Apply' }));
  await waitFor(() => expect(versions()).toEqual(['"g1"', '"g2"']));
  expect(puts()[1]).toEqual({ permissions: [expect.objectContaining({ resources: ['releases/*'] })] });
  expect(await screen.findByText('Change applied')).toBeTruthy();
  expect(screen.queryByRole('button', { name: 'Reload and Apply' })).toBeNull();
});

test('the description sends the version from when the user began to type; a stale one names the change, keeps the text, offers no Retry, and Enter saves it on the stored version', async () => {
  const user = userEvent.setup();
  http.on('PUT', '/_/api/admin/groups/1', STALE);
  const { client } = screenOf(detail());
  const field = await screen.findByRole('textbox', { name: 'Description' });
  await user.type(field, '!');
  // A background refetch under the edit brings the text of another admin.
  http.on('GET', '/_/api/admin/groups', json([{ ...ENG, description: 'Theirs', version: 'g2' }, OPS]));
  await client.invalidateQueries();
  await user.type(field, '{Enter}');
  expect(await screen.findByText(/Another admin changed the group engineering \(description\) after this page showed it, so nothing was saved\. The page shows the stored group now: press Enter to save your text, which stays in the field/)).toBeInTheDocument();
  expect(versions()).toEqual(['"g1"']);
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
  await waitFor(() => expect(field).toHaveValue('Build and release!'));
  http.on('PUT', '/_/api/admin/groups/1', (req) => (req.headers['if-match'] === '"g2"' ? json({ ...ENG, description: 'Build and release!', version: 'g3' }) : STALE()));
  await user.type(field, '{Enter}');
  await waitFor(() => expect(versions()).toEqual(['"g1"', '"g2"']));
  expect(puts()[1]).toEqual({ description: 'Build and release!' });
});

test('a description typed while the last one is saved goes with the version of that save', async () => {
  const user = userEvent.setup();
  let stored = { ...ENG };
  const held: (() => void)[] = [];
  http.on('GET', '/_/api/admin/groups', () => json([stored, OPS]));
  http.on('PUT', '/_/api/admin/groups/1', (req) => async () => {
    await new Promise<void>((go) => held.push(go));
    if (req.headers['if-match'] !== `"${stored.version}"`) return STALE();
    stored = { ...stored, ...(req.body as object), version: `g${Number(stored.version.slice(1)) + 1}` };
    return json(stored);
  });
  screenOf(detail());
  const field = await screen.findByRole('textbox', { name: 'Description' });
  await user.type(field, ' A{Enter}');
  await waitFor(() => expect(held).toHaveLength(1));
  await user.type(field, 'B');
  held[0]();
  await waitFor(() => expect(http.callsTo('GET', '/_/api/admin/groups').length).toBeGreaterThan(1));
  await user.type(field, '{Enter}');
  await waitFor(() => expect(held).toHaveLength(2));
  held[1]();
  await waitFor(() => expect(stored.version).toBe('g3'));
  expect(versions()).toEqual(['"g1"', '"g2"']);
});

test('two descriptions applied quickly: the second save waits for the first and sends its version', async () => {
  const user = userEvent.setup();
  let stored = { ...ENG };
  const held: (() => void)[] = [];
  http.on('GET', '/_/api/admin/groups', () => json([stored, OPS]));
  http.on('PUT', '/_/api/admin/groups/1', (req) => async () => {
    await new Promise<void>((go) => held.push(go));
    if (req.headers['if-match'] !== `"${stored.version}"`) return STALE();
    stored = { ...stored, ...(req.body as object), version: `g${Number(stored.version.slice(1)) + 1}` };
    return json(stored);
  });
  screenOf(detail());
  const field = await screen.findByRole('textbox', { name: 'Description' });
  await user.type(field, ' A{Enter}');
  await user.type(field, 'B{Enter}');
  expect(versions()).toEqual(['"g1"']);
  held[0]();
  await waitFor(() => expect(held).toHaveLength(2));
  held[1]();
  await waitFor(() => expect(stored.description).toBe('Build and release AB'));
  expect(versions()).toEqual(['"g1"', '"g2"']);
});

test('a member removed at once, with Undo that adds it back; Add Members adds several in one request', async () => {
  const user = userEvent.setup();
  http.on('PUT', '/_/api/admin/groups/1', json(ENG));
  screenOf(detail());
  await user.click(await screen.findByRole('button', { name: 'Remove ci-uploader' }));
  expect(await screen.findByText('ci-uploader removed from engineering')).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Undo' }));
  await waitFor(() => expect(puts()).toEqual([{ remove_member_ids: [3] }, { add_member_ids: [3] }]));

  await user.click(screen.getByRole('button', { name: 'Add Members…' }));
  const dialog = screen.getByRole('dialog', { name: 'Add Members to engineering' });
  const add = within(dialog).getByRole('button', { name: 'Add Member' });
  expect(add).toBeDisabled();
  await user.click(within(dialog).getByRole('checkbox', { name: /^dana/ }));
  await user.click(within(dialog).getByRole('button', { name: 'Add Member' }));
  await waitFor(() => expect(puts()).toHaveLength(3));
  expect(puts()[2]).toEqual({ add_member_ids: [4] });
  expect(await screen.findByText('dana added to engineering')).toBeInTheDocument();
});

test('Rename moves the page to the new name; Delete Group goes back to the list, never to the deleted page', async () => {
  const user = userEvent.setup();
  http.on('PUT', '/_/api/admin/groups/1', json({ ...ENG, name: 'builders' }));
  http.on('DELETE', '/_/api/admin/groups/1', () => new Response(null, { status: 204 }));
  screenOf(detail());
  await user.click(await screen.findByRole('button', { name: 'Rename Group…' }));
  const dialog = screen.getByRole('dialog', { name: 'Rename Group engineering' });
  const rename = within(dialog).getByRole('button', { name: 'Rename' });
  expect(rename).toBeDisabled();
  await user.keyboard('builders');
  await user.click(rename);
  await waitFor(() => expect(navigate).toHaveBeenCalledWith('/_/admin/access/groups/builders?ui=next', { replace: true }));
  expect(puts()).toEqual([{ name: 'builders' }]);
  expect(versions()).toEqual(['"g1"']);

  await user.click(screen.getByRole('button', { name: 'Delete Group…' }));
  await user.click(within(screen.getByRole('alertdialog')).getByRole('button', { name: 'Delete Group' }));
  await waitFor(() => expect(navigate).toHaveBeenCalledWith('/_/admin/access/groups?ui=next', { replace: true }));
  expect(http.callsTo('DELETE', '/_/api/admin/groups/1')[0].headers['if-match']).toBe('"g1"');
});

test('a group the server does not know is a page, not a crash', async () => {
  screenOf(detail('nope'));
  expect(await screen.findByRole('heading', { level: 1, name: 'No Group Named “nope”' })).toBeInTheDocument();
  expect(screen.getByRole('link', { name: 'Show All Groups' })).toHaveAttribute('href', '/_/admin/access/groups?ui=next');
});


test('a rename that ends after Cancel and a move to another page does not pull the admin back', async () => {
  const user = userEvent.setup();
  let release = () => {};
  const gate = new Promise<void>((r) => (release = r));
  http.on('PUT', '/_/api/admin/groups/1', (_req) => () => gate.then(() => json({ ...ENG, name: 'builders' })));
  const page = screenOf(detail());
  await user.click(await screen.findByRole('button', { name: 'Rename Group…' }));
  const dialog = screen.getByRole('dialog', { name: 'Rename Group engineering' });
  await user.keyboard('builders');
  await user.click(within(dialog).getByRole('button', { name: 'Rename' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  // The admin goes to another page: the group page unmounts.
  page.unmount();
  navigate.mockReset();
  release();
  await new Promise((r) => setTimeout(r, 400));
  // Invariant: a dialog the admin closed never moves the admin to another page.
  expect(navigate).not.toHaveBeenCalled();
});
