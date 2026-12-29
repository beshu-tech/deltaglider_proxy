import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { ExternalAuthView } from '../next/ExternalAuthPage';
import { GroupDetail } from '../next/GroupsPage';
import { UserDetail, UsersList } from '../next/UsersPage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

// A server that keeps one row per kind and refuses a stale If-Match, like the proxy.
const EXT = '/_/api/admin/ext-auth';
const GROUPS = '/_/api/admin/groups';
const P1 = { id: 1, name: 'google', provider_type: 'oidc', enabled: true, priority: 0, display_name: 'Google', client_id: 'cid', client_secret: '****', issuer_url: 'https://accounts.google.com', scopes: 'openid email', extra_config: {}, created_at: '', updated_at: '', version: 'p1' };
const R1 = { id: 7, provider_id: 1, priority: 0, match_type: 'email_glob', match_field: 'email', match_value: '*@co.com', group_id: 3, created_at: '', version: 'r1' };
const ENG = { id: 3, name: 'engineering', description: 'Build', permissions: [], member_ids: [], created_at: '', version: 'g1' };
const OPS = { id: 4, name: 'ops', description: '', permissions: [], member_ids: [], created_at: '', version: 'o1' };

let http: ReturnType<typeof mockFetch>;
const store = { provider: { ...P1 } as Record<string, unknown>, rule: { ...R1 } as Record<string, unknown>, group: { ...ENG } as Record<string, unknown> };
let serial = 0;

/** A PUT that checks If-Match, applies the body and bumps the version. */
const putInto = (key: keyof typeof store) => (req: { headers: Record<string, string>; body: unknown }) => () => {
  if (req.headers['if-match'] !== `"${String(store[key].version)}"`) return json({ error: 'stale_version', message: 'changed' }, 409);
  store[key] = { ...store[key], ...(req.body as object), version: `${String(store[key].version).slice(0, 1)}v${++serial}` };
  return json(store[key]);
};
/** What another admin does between the open of the dialog and its save. */
const other = (key: keyof typeof store, change: object) => {
  store[key] = { ...store[key], ...change, version: `${String(store[key].version).slice(0, 1)}x${++serial}` };
};

beforeEach(() => {
  http = mockFetch();
  serial = 0;
  store.provider = { ...P1 };
  store.rule = { ...R1 };
  store.group = { ...ENG };
  http.on('GET', `${EXT}/providers`, () => json([store.provider]));
  http.on('GET', `${EXT}/mappings`, () => json([store.rule]));
  http.on('GET', `${EXT}/identities`, json([]));
  http.on('GET', GROUPS, () => json([store.group, OPS]));
  http.on('GET', '/_/api/admin/users', json([]));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [], oauth_callback_url: 'https://proxy.example/cb' }));
  http.on('PUT', `${EXT}/providers/1`, putInto('provider'));
  http.on('PUT', `${EXT}/mappings/7`, putInto('rule'));
  http.on('PUT', `${GROUPS}/3`, putInto('group'));
});

const screenOf = (ui: ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );
const ext = () => screenOf(<ExternalAuthView onSessionExpired={vi.fn()} />);
const menu = async (name: string) => {
  await userEvent.setup().click(await screen.findByRole('button', { name: `${name} Menu` }));
  return screen.findByRole('menu');
};
const bodies = (path: string) => http.callsTo('PUT', path).map((c) => c.body);

test('provider: a field only the other admin changed is kept, named, and the next save goes through with no tick', async () => {
  const user = userEvent.setup();
  ext();
  await user.click(within(await menu('Google')).getByRole('menuitem', { name: 'Edit Provider…' }));
  const dialog = await screen.findByRole('dialog');
  await user.type(within(dialog).getByRole('textbox', { name: 'Display Name' }), '!');
  other('provider', { scopes: 'openid email groups' });
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  expect(await within(dialog).findByText(/Their change stays: Scopes\. Your changes are kept: save again/)).toBeInTheDocument();
  expect(within(dialog).getByRole('textbox', { name: 'Scopes' })).toHaveValue('openid email groups');
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(http.callsTo('PUT', `${EXT}/providers/1`)).toHaveLength(2));
  expect(bodies(`${EXT}/providers/1`)[1]).toEqual({ display_name: 'Google!' });
  expect(store.provider).toMatchObject({ display_name: 'Google!', scopes: 'openid email groups' });
});

test('provider: a field both admins changed keeps the draft, names the field and waits for a tick', async () => {
  const user = userEvent.setup();
  ext();
  await user.click(within(await menu('Google')).getByRole('menuitem', { name: 'Edit Provider…' }));
  const dialog = await screen.findByRole('dialog');
  await user.type(within(dialog).getByRole('textbox', { name: 'Display Name' }), '!');
  other('provider', { display_name: 'Theirs', scopes: 'openid' });
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  expect(await within(dialog).findByText(/Another admin changed the provider google after you opened this dialog, so nothing was saved\. Their change stays: Scopes\. You both changed: Display name/)).toBeInTheDocument();
  expect(within(dialog).getByRole('textbox', { name: 'Display Name' })).toHaveValue('Google!');
  expect(http.callsTo('PUT', `${EXT}/providers/1`)).toHaveLength(1);
  const save = within(dialog).getByRole('button', { name: 'Save' });
  expect(save).toBeDisabled();
  await user.click(within(dialog).getByRole('checkbox', { name: 'Replace Display name' }));
  await user.click(save);
  await waitFor(() => expect(store.provider.display_name).toBe('Google!'));
  expect(store.provider.scopes).toBe('openid');
});

test('provider: a typed client secret asks a tick when the row changed, and no value is printed', async () => {
  const user = userEvent.setup();
  ext();
  await user.click(within(await menu('Google')).getByRole('menuitem', { name: 'Edit Provider…' }));
  const dialog = await screen.findByRole('dialog');
  await user.type(within(dialog).getByLabelText('Client Secret'), 'typed-s3cret');
  other('provider', { scopes: 'openid' });
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  expect(await within(dialog).findByText(/The proxy cannot show if another admin changed: Client secret \(a secret\)\. Tick each one/)).toBeInTheDocument();
  expect(dialog.textContent).not.toContain('typed-s3cret');
  expect(http.callsTo('PUT', `${EXT}/providers/1`)).toHaveLength(1);
  await user.click(within(dialog).getByRole('checkbox', { name: 'Replace Client secret (a secret)' }));
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(bodies(`${EXT}/providers/1`)).toHaveLength(2));
  expect(bodies(`${EXT}/providers/1`)[1]).toEqual({ client_secret: 'typed-s3cret' });
});

test('mapping rule: a change on another field merges; the same field asks a tick', async () => {
  const user = userEvent.setup();
  ext();
  await user.click(within(await menu('Email pattern *@co.com')).getByRole('menuitem', { name: 'Edit Rule…' }));
  let dialog = await screen.findByRole('dialog');
  await user.type(within(dialog).getByRole('textbox', { name: 'Value' }), 'x');
  other('rule', { priority: 7 });
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await within(dialog).findByText(/Their change stays: Priority\. Your changes are kept: save again/)).toBeInTheDocument();
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(store.rule.match_value).toBe('*@co.comx'));
  expect(store.rule.priority).toBe(7);
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());

  await user.click(within(await menu('Email pattern *@co.comx')).getByRole('menuitem', { name: 'Edit Rule…' }));
  dialog = await screen.findByRole('dialog');
  await user.type(within(dialog).getByRole('textbox', { name: 'Value' }), 'y');
  other('rule', { match_value: '*@theirs.com' });
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await within(dialog).findByText(/You both changed: Match value/)).toBeInTheDocument();
  expect(within(dialog).getByRole('textbox', { name: 'Value' })).toHaveValue('*@co.comxy');
  expect(within(dialog).getByRole('button', { name: 'Save Rule' })).toBeDisabled();
  await user.click(within(dialog).getByRole('checkbox', { name: 'Replace Match value' }));
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(store.rule.match_value).toBe('*@co.comxy'));
});

test('mapping rule: one admin changes the match, the other the group: the form shows their group, and a tick saves both', async () => {
  const user = userEvent.setup();
  ext();
  await user.click(within(await menu('Email pattern *@co.com')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  const value = within(dialog).getByRole('textbox', { name: 'Value' });
  await user.clear(value);
  await user.type(value, '*');
  other('rule', { group_id: 4 });
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await within(dialog).findByText(/Their change stays: Group id/)).toBeInTheDocument();
  expect(dialog.textContent).not.toMatch(/You both changed/);
  expect(within(dialog).getByRole('button', { name: 'Save Rule' })).toBeDisabled();
  expect(store.rule).toMatchObject({ match_value: '*@co.com', group_id: 4 });
  await user.click(within(dialog).getByRole('checkbox', { name: 'Save with their Group id' }));
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(store.rule).toMatchObject({ match_value: '*', group_id: 4 }));
});

const renameDialog = async (user: ReturnType<typeof userEvent.setup>, to: string) => {
  screenOf(<GroupDetail name="engineering" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'Rename Group…' }));
  const dialog = screen.getByRole('dialog', { name: 'Rename Group engineering' });
  const name = within(dialog).getByRole('textbox', { name: 'Name' });
  await user.clear(name);
  await user.type(name, to);
  return dialog;
};

test('group rename: a field only the other admin changed is kept and the next rename goes through', async () => {
  const user = userEvent.setup();
  const dialog = await renameDialog(user, 'platform');
  other('group', { description: 'Theirs' });
  await user.click(within(dialog).getByRole('button', { name: 'Rename' }));
  expect(await within(dialog).findByText(/Their change stays: Description\. Your changes are kept: save again/)).toBeInTheDocument();
  await user.click(within(dialog).getByRole('button', { name: 'Rename' }));
  await waitFor(() => expect(store.group).toMatchObject({ name: 'platform', description: 'Theirs' }));
  expect(http.callsTo('PUT', `${GROUPS}/3`)).toHaveLength(2);
});

test('group rename: another admin renamed the group too, so the draft is kept and a tick is needed', async () => {
  const user = userEvent.setup();
  const dialog = await renameDialog(user, 'mine');
  other('group', { name: 'theirs' });
  await user.click(within(dialog).getByRole('button', { name: 'Rename' }));
  expect(await within(dialog).findByText(/You both changed: Name/)).toBeInTheDocument();
  expect(within(dialog).getByRole('textbox', { name: 'Name' })).toHaveValue('mine');
  expect(within(dialog).getByRole('button', { name: 'Rename' })).toBeDisabled();
  await user.click(within(dialog).getByRole('checkbox', { name: 'Replace Name' }));
  await user.click(within(dialog).getByRole('button', { name: 'Rename' }));
  await waitFor(() => expect(store.group.name).toBe('mine'));
});

test('a tick given for one admin value must not replace a third admin value written after the tick', async () => {
  const user = userEvent.setup();
  ext();
  await user.click(within(await menu('Email pattern *@co.com')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.type(within(dialog).getByRole('textbox', { name: 'Value' }), 'y');
  other('rule', { match_value: '*@b.com' });
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await within(dialog).findByText(/You both changed: Match value/)).toBeInTheDocument();
  await user.click(within(dialog).getByRole('checkbox', { name: 'Replace Match value' }));
  // Admin C writes the same field after the tick and before the second Save.
  other('rule', { match_value: '*@c.com' });
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(http.callsTo('PUT', `${EXT}/mappings/7`).length).toBeGreaterThanOrEqual(2));
  await new Promise((r) => setTimeout(r, 200));
  // Invariant: C's value stays until a fresh tick for it.
  expect(store.rule.match_value).toBe('*@c.com');
});

test('mapping rule: the match type, claim name and value merge as one predicate, never as a mix of two admins', async () => {
  const user = userEvent.setup();
  ext();
  await user.click(within(await menu('Email pattern *@co.com')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.type(within(dialog).getByRole('textbox', { name: 'Value' }), 'x');
  other('rule', { match_type: 'email_domain' });
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await within(dialog).findByText(/Their change stays: Match type/)).toBeInTheDocument();
  expect(dialog.textContent).not.toMatch(/You both changed/);
  expect(store.rule).toMatchObject({ match_type: 'email_domain', match_value: '*@co.com' });
  expect(within(dialog).getByRole('combobox', { name: 'Match' })).toHaveValue('email_domain');
  expect(within(dialog).getByRole('button', { name: 'Save Rule' })).toBeDisabled();
  await user.click(within(dialog).getByRole('checkbox', { name: 'Save with their Match type' }));
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(store.rule).toMatchObject({ match_type: 'email_domain', match_value: '*@co.comx' }));
});

const DANA = { id: 4, name: 'dana', access_key_id: 'AKDANA', enabled: false, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: [], version: 'u1' };
const userStore = () => {
  const box = { user: { ...DANA } as Record<string, unknown> };
  http.on('GET', '/_/api/admin/users', () => json([box.user]));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('PUT', '/_/api/admin/users/4', (req) => () => {
    if (req.headers['if-match'] !== `"${String(box.user.version)}"`) return json({ error: 'stale_version', message: 'changed' }, 409);
    box.user = { ...box.user, ...(req.body as object), version: `u${++serial}` };
    return json(box.user);
  });
  return box;
};
const WIDER = [{ id: 9, effect: 'Allow', actions: ['*'], resources: ['*'] }];

test('provider Enable sends the version the page shows; a newer row is named, shown, and nothing is sent until the next press', async () => {
  const user = userEvent.setup();
  store.provider = { ...P1, enabled: false };
  ext();
  const items = await menu('Google');
  other('provider', { issuer_url: 'https://idp.other.example' });
  await user.click(within(items).getByRole('menuitem', { name: 'Enable Provider' }));
  expect(await screen.findByText(/Another admin changed the provider Google \(Issuer URL\) after this page showed it, so nothing was saved\. The page shows the stored provider now: press again/)).toBeInTheDocument();
  expect(store.provider.enabled).toBe(false);
  expect(http.callsTo('PUT', `${EXT}/providers/1`)).toHaveLength(1);
  expect(screen.queryByRole('button', { name: 'Retry' })).toBeNull();
  await user.click(within(await menu('Google')).getByRole('menuitem', { name: 'Enable Provider' }));
  await waitFor(() => expect(store.provider.enabled).toBe(true));
  expect(http.callsTo('PUT', `${EXT}/providers/1`)).toHaveLength(2);
});

test('provider Disable: a newer row keeps the dialog open with the sentence; the next press disables the stored provider', async () => {
  const user = userEvent.setup();
  ext();
  await user.click(within(await menu('Google')).getByRole('menuitem', { name: 'Disable Provider…' }));
  const dialog = await screen.findByRole('alertdialog', { name: 'Disable Google?' });
  other('provider', { client_id: 'cid-2' });
  await user.click(within(dialog).getByRole('button', { name: 'Disable Provider' }));
  expect(await screen.findByText(/Another admin changed the provider Google \(Client ID\) after this page showed it, so nothing was saved/)).toBeInTheDocument();
  expect(store.provider).toMatchObject({ enabled: true, client_id: 'cid-2' });
  await user.click(within(screen.getByRole('alertdialog', { name: 'Disable Google?' })).getByRole('button', { name: 'Disable Provider' }));
  await waitFor(() => expect(store.provider).toMatchObject({ enabled: false, client_id: 'cid-2' }));
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
});

test('user Enable in the list sends the version the page shows; a newer row is named and nothing is sent until the next press', async () => {
  const user = userEvent.setup();
  const box = userStore();
  screenOf(<UsersList search="" navigate={vi.fn()} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />);
  await user.click(await screen.findByRole('button', { name: 'dana Menu' }));
  const items = await screen.findByRole('menu');
  box.user = { ...box.user, permissions: WIDER, version: 'ux' };
  await user.click(within(items).getByRole('menuitem', { name: 'Enable' }));
  expect(await screen.findByText(/Another admin changed the user dana \(Permissions\) after this page showed it, so nothing was saved/)).toBeInTheDocument();
  expect(box.user.enabled).toBe(false);
  expect(http.callsTo('PUT', '/_/api/admin/users/4')).toHaveLength(1);
});

test('user Enabled switch sends the version the page shows; a newer row is named and the switch shows the stored value', async () => {
  const user = userEvent.setup();
  const box = userStore();
  screenOf(<UserDetail name="dana" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  const sw = await screen.findByRole('switch', { name: /Enabled/ });
  box.user = { ...box.user, permissions: WIDER, version: 'ux' };
  await user.click(sw);
  expect(await screen.findByText(/Another admin changed the user dana \(Permissions\) after this page showed it, so nothing was saved/)).toBeInTheDocument();
  expect(box.user.enabled).toBe(false);
  await waitFor(() => expect(screen.getByRole('switch', { name: /Enabled/ })).not.toBeChecked());
  expect(http.callsTo('PUT', '/_/api/admin/users/4')).toHaveLength(1);
});
