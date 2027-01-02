import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { ExternalAuthView } from '../next/ExternalAuthPage';
import { gone, json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const API = '/_/api/admin/ext-auth';
const GOOGLE = {
  id: 1, name: 'google', provider_type: 'oidc', enabled: true, priority: 0, display_name: 'Google', client_id: 'cid',
  client_secret: '****', issuer_url: 'https://accounts.google.com', scopes: 'openid email', extra_config: {}, created_at: '', updated_at: '', version: 'p1',
};
const OKTA = { ...GOOGLE, id: 2, name: 'okta', display_name: 'Okta', enabled: false, version: 'o1' };
const RULE = { id: 7, provider_id: 1, priority: 0, match_type: 'email_glob', match_field: 'email', match_value: '*@co.com', group_id: 3, created_at: '', version: 'r1' };
const ENG = { id: 3, name: 'engineering', description: '', permissions: [], member_ids: [], created_at: '' };
const ALICE = { id: 1, user_id: 9, provider_id: 1, external_sub: 'sub-1', email: 'alice@co.com', created_at: '' };

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', `${API}/providers`, json([GOOGLE, OKTA]));
  http.on('GET', `${API}/mappings`, json([RULE]));
  http.on('GET', `${API}/identities`, json([ALICE]));
  http.on('GET', '/_/api/admin/groups', json([ENG]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [], oauth_callback_url: 'https://proxy.example/_/api/admin/oauth/callback' }));
});

const view = () =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <ExternalAuthView onSessionExpired={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );
const menu = async (name: string) => {
  await userEvent.setup().click(await screen.findByRole('button', { name: `${name} Menu` }));
  return screen.findByRole('menu');
};

test('the page lists the providers, the rules and the sign-ins; the stored secret mask is never shown', async () => {
  view();
  expect(await screen.findByText('Google')).toBeInTheDocument();
  expect(screen.getByText('OIDC · okta · Disabled')).toBeInTheDocument();
  expect(screen.getByText('Email pattern *@co.com')).toBeInTheDocument();
  expect(screen.getByText('Group engineering · Google')).toBeInTheDocument();
  expect(screen.getByRole('heading', { level: 2, name: 'Sign-Ins (1)' })).toBeInTheDocument();
  expect(document.body.textContent).not.toContain('****');
});

test('nothing configured: one placeholder with Add Provider…', async () => {
  for (const p of ['providers', 'mappings', 'identities']) http.on('GET', `${API}/${p}`, json([]));
  view();
  expect(await screen.findByRole('heading', { name: 'No Identity Providers' })).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Add Provider…' })).toBeInTheDocument();
});

test('declarative mode: read-only banner, no add or edit; Test Connection stays', async () => {
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'declarative', env_overrides: [] }));
  view();
  expect(await screen.findByText('Read-only: the YAML configuration owns the providers and mapping rules.')).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: 'Add Provider…' })).toBeNull();
  expect(screen.queryByRole('button', { name: 'Add Rule…' })).toBeNull();
  expect(screen.queryByRole('button', { name: /Email pattern .* Menu/ })).toBeNull();
  const items = within(await menu('Google')).getAllByRole('menuitem').map((i) => i.textContent);
  expect(items).toEqual(['Test Connection']);
});

test('Add Provider: the action waits for a valid form; the request carries the typed secret once', async () => {
  http.on('POST', `${API}/providers`, json({ ...GOOGLE, id: 5, name: 'corp' }, 201));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Add Provider…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add Provider' });
  const add = within(dialog).getByRole('button', { name: 'Add Provider' });
  expect(add).toBeDisabled();
  expect(within(dialog).getByText('https://proxy.example/_/api/admin/oauth/callback')).toBeInTheDocument();
  await user.type(within(dialog).getByRole('textbox', { name: 'Provider Name' }), 'corp');
  await user.type(within(dialog).getByRole('textbox', { name: 'Client ID' }), 'corp-client');
  await user.type(within(dialog).getByLabelText('Client Secret'), 'cl1ent-s3cret');
  await user.click(add);
  await waitFor(() => expect(http.callsTo('POST', `${API}/providers`)).toHaveLength(1));
  expect(http.callsTo('POST', `${API}/providers`)[0].body).toMatchObject({ name: 'corp', provider_type: 'oidc', enabled: true, client_id: 'corp-client', client_secret: 'cl1ent-s3cret' });
  expect(await screen.findByText('Provider corp added')).toBeInTheDocument();
  expect(document.body.textContent).not.toContain('cl1ent-s3cret');
});

test('Edit Provider: an empty secret keeps the stored one; a moved issuer says the secret clears; Test Connection tries the form', async () => {
  http.on('PUT', `${API}/providers/1`, json(GOOGLE));
  http.on('POST', `${API}/providers/1/test`, json({ success: true, issuer: 'https://login.example' }));
  const user = userEvent.setup();
  view();
  await user.click(within(await menu('Google')).getByRole('menuitem', { name: 'Edit Provider…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Provider google' });
  expect(within(dialog).getByLabelText('Client Secret')).toHaveValue('');
  const issuer = within(dialog).getByRole('textbox', { name: 'Issuer URL' });
  await user.clear(issuer);
  await user.type(issuer, 'https://login.example');
  expect(within(dialog).getByText(/Saving this change clears the stored client secret/)).toBeInTheDocument();
  await user.click(within(dialog).getByRole('button', { name: 'Test Connection' }));
  expect(await within(dialog).findByText('Connected. Issuer: https://login.example')).toBeInTheDocument();
  expect(http.callsTo('POST', `${API}/providers/1/test`)[0].body).toMatchObject({ issuer_url: 'https://login.example', client_secret: '' });
  expect(http.callsTo('PUT', `${API}/providers/1`)).toHaveLength(0);
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  await waitFor(() => expect(http.callsTo('PUT', `${API}/providers/1`)).toHaveLength(1));
  expect(http.callsTo('PUT', `${API}/providers/1`)[0].body).toEqual({ issuer_url: 'https://login.example' });
});

test('a save the server refuses (422) stays in the dialog with its reason', async () => {
  http.on('PUT', `${API}/providers/1`, json({ error: 'issuer_url: a private address needs allow_local' }, 422));
  const user = userEvent.setup();
  view();
  await user.click(within(await menu('Google')).getByRole('menuitem', { name: 'Edit Provider…' }));
  const dialog = await screen.findByRole('dialog');
  await user.type(within(dialog).getByRole('textbox', { name: 'Display Name' }), '!');
  await user.click(within(dialog).getByRole('button', { name: 'Save' }));
  expect(await within(dialog).findByRole('alert')).toHaveTextContent(/allow_local/);
});

test('a rule whose expression the server refuses says so at the Value field, in plain words, and clears when the value changes', async () => {
  http.on('POST', `${API}/mappings`, json({ error: 'invalid email_regex pattern: ([unclosed' }, 400));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Add Rule…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add Rule' });
  await user.selectOptions(within(dialog).getByRole('combobox', { name: 'Match' }), 'Email regular expression');
  await user.type(within(dialog).getByRole('textbox', { name: 'Value' }), '([[unclosed');
  await user.selectOptions(within(dialog).getByRole('combobox', { name: 'Group' }), 'engineering');
  await user.click(within(dialog).getByRole('button', { name: 'Add Rule' }));
  const value = within(dialog).getByRole('textbox', { name: 'Value' });
  expect(await within(dialog).findByText('This is not a valid regular expression')).toBeInTheDocument();
  expect(value).toBeInvalid();
  expect(dialog.textContent).not.toMatch(/email_regex|unclosed\./);
  expect(within(dialog).queryByRole('alert')).toBeNull();
  await user.type(value, ')');
  expect(within(dialog).queryByText('This is not a valid regular expression')).toBeNull();
});

test('Disable the last enabled provider: the confirmation says no external sign-in is left, then disables', async () => {
  http.on('PUT', `${API}/providers/1`, json({ ...GOOGLE, enabled: false }));
  const user = userEvent.setup();
  view();
  await user.click(within(await menu('Google')).getByRole('menuitem', { name: 'Disable Provider…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Disable Google?' });
  expect(ask).toHaveTextContent('No other provider is enabled, so no one can sign in with an external account after this.');
  expect(http.callsTo('PUT', `${API}/providers/1`)).toHaveLength(0);
  await user.click(within(ask).getByRole('button', { name: 'Disable Provider' }));
  await waitFor(() => expect(http.callsTo('PUT', `${API}/providers/1`)[0]?.body).toEqual({ enabled: false }));
});

test('Delete Provider names what goes with it (its rules and sign-in links)', async () => {
  http.on('DELETE', `${API}/providers/1`, () => new Response(null, { status: 204 }));
  const user = userEvent.setup();
  view();
  await user.click(within(await menu('Google')).getByRole('menuitem', { name: 'Delete Provider…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Delete Provider Google?' });
  expect(ask).toHaveTextContent('1 mapping rule for this provider is deleted with it');
  expect(ask).toHaveTextContent('The sign-in links of 1 person to it are deleted: alice@co.com. Their users stay');
  await user.click(within(ask).getByRole('button', { name: 'Delete Provider' }));
  await waitFor(() => expect(http.callsTo('DELETE', `${API}/providers/1`)).toHaveLength(1));
  expect(http.callsTo('DELETE', `${API}/providers/1`)[0].body).toEqual({ mapping_rules: [{ id: 7, version: 'r1' }], identities: [1] });
});

test('rules: Add Rule waits for a group and a value; Edit Rule changes the rule it opened; Delete Rule asks', async () => {
  http.on('POST', `${API}/mappings`, json({ ...RULE, id: 8 }, 201));
  http.on('PUT', `${API}/mappings/7`, json(RULE));
  http.on('DELETE', `${API}/mappings/7`, () => new Response(null, { status: 204 }));
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Add Rule…' }));
  let dialog = await screen.findByRole('dialog', { name: 'Add Rule' });
  expect(within(dialog).getByRole('button', { name: 'Add Rule' })).toBeDisabled();
  await user.type(within(dialog).getByRole('textbox', { name: 'Value' }), '*@new.com');
  await user.selectOptions(within(dialog).getByRole('combobox', { name: 'Group' }), 'engineering');
  await user.click(within(dialog).getByRole('button', { name: 'Add Rule' }));
  await waitFor(() => expect(http.callsTo('POST', `${API}/mappings`)).toHaveLength(1));
  expect(http.callsTo('POST', `${API}/mappings`)[0].body).toEqual({ match_type: 'email_glob', match_field: 'email', match_value: '*@new.com', group_id: 3, provider_id: null });

  await user.click(within(await menu('Email pattern *@co.com')).getByRole('menuitem', { name: 'Edit Rule…' }));
  dialog = await screen.findByRole('dialog', { name: 'Edit Rule' });
  await user.selectOptions(within(dialog).getByRole('combobox', { name: 'Provider' }), 'All providers');
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(http.callsTo('PUT', `${API}/mappings/7`)).toHaveLength(1));
  expect(http.callsTo('PUT', `${API}/mappings/7`)[0].body).toEqual({ provider_id: null });

  await user.click(within(await menu('Email pattern *@co.com')).getByRole('menuitem', { name: 'Delete Rule…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Delete Rule?' });
  expect(ask).toHaveTextContent('People who signed in before keep signing in. Each person that this rule matched loses the group engineering now');
  // R32-8: the subject is a readable phrase, not the raw field, match type and value.
  expect(ask).toHaveTextContent('Rule "email matches *@co.com"');
  expect(ask).not.toHaveTextContent('email email_glob');
  await user.click(within(ask).getByRole('button', { name: 'Delete Rule' }));
  await waitFor(() => expect(http.callsTo('DELETE', `${API}/mappings/7`)).toHaveLength(1));
});

test('Add Rule starts with no group: a Value alone keeps the button off and names Group', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Add Rule…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add Rule' });
  expect(within(dialog).getByRole('combobox', { name: 'Group' })).toHaveValue('');
  await user.type(within(dialog).getByRole('textbox', { name: 'Value' }), '*@new.com');
  expect(within(dialog).getByRole('button', { name: 'Add Rule' })).toBeDisabled();
  expect(within(dialog).getByRole('status')).toHaveTextContent('Fill in Group to continue');
  await user.selectOptions(within(dialog).getByRole('combobox', { name: 'Group' }), 'engineering');
  expect(within(dialog).getByRole('button', { name: 'Add Rule' })).toBeEnabled();
  expect(within(dialog).queryByRole('option', { name: 'Choose a group' })).toBeNull();
});

test('no group: Add Rule is off and says why', async () => {
  http.on('GET', '/_/api/admin/groups', json([]));
  view();
  const add = await screen.findByRole('button', { name: 'Add Rule…' });
  expect(add).toBeDisabled();
  expect(add).toHaveAccessibleDescription(/Create one on the Groups page first/);
});

test('Preview shows the groups; a failed preview is a failure, not "no rule matches"', async () => {
  http.on('POST', `${API}/mappings/preview`, json({ group_ids: [3], group_names: ['engineering'] }));
  const user = userEvent.setup();
  view();
  const field = await screen.findByRole('textbox', { name: 'Email Address' });
  await user.type(field, 'bob@co.com{Enter}');
  expect(await screen.findByText('This address gets the group engineering')).toBeInTheDocument();
  http.on('POST', `${API}/mappings/preview`, json({ error: 'boom' }, 500));
  await user.type(field, 'x');
  await user.click(screen.getByRole('button', { name: 'Check' }));
  await waitFor(() => expect(http.callsTo('POST', `${API}/mappings/preview`)).toHaveLength(2));
  expect(screen.queryByText(/No email rule matches/)).toBeNull();
  expect(screen.queryByText(/This address gets/)).toBeNull();
});

test('a provider and a rule: Save and Delete send the version of the row, and a stale one keeps the draft and says to save again', async () => {
  const STALE = json({ error: 'stale_version', message: 'changed' }, 409);
  for (const path of [`${API}/providers/1`, `${API}/mappings/7`]) for (const method of ['PUT', 'DELETE']) http.on(method, path, STALE);
  http.on('GET', `${API}/providers`, json([{ ...GOOGLE, version: 'p1' }, OKTA]));
  http.on('GET', `${API}/mappings`, json([{ ...RULE, version: 'r1' }]));
  const user = userEvent.setup();
  view();
  const rows = [
    { entity: 'provider' as const, row: 'Google', noun: 'Provider', save: 'Save', path: `${API}/providers/1`, version: '"p1"' },
    { entity: 'mapping_rule' as const, row: 'Email pattern *@co.com', noun: 'Rule', save: 'Save Rule', path: `${API}/mappings/7`, version: '"r1"' },
  ];
  for (const { row, noun, save, path, version } of rows) {
    await user.click(within(await menu(row)).getByRole('menuitem', { name: `Edit ${noun}…` }));
    const dialog = await screen.findByRole('dialog');
    await user.type(within(dialog).getByRole('textbox', { name: noun === 'Rule' ? 'Value' : 'Display Name' }), '!');
    await user.click(within(dialog).getByRole('button', { name: save }));
    expect(await within(dialog).findByText(/nothing was saved\. Your changes are kept: save again/)).toBeInTheDocument();
    await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
    await user.click(within(await screen.findByRole('alertdialog', { name: 'Discard Your Input?' })).getByRole('button', { name: 'Discard' }));
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    await user.click(within(await menu(row)).getByRole('menuitem', { name: `Delete ${noun}…` }));
    const ask = await screen.findByRole('alertdialog');
    await user.click(within(ask).getByRole('button', { name: `Delete ${noun}` }));
    await waitFor(() => expect(http.callsTo('DELETE', path)).toHaveLength(1));
    await user.click(within(ask).getByRole('button', { name: 'Cancel' }));
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
    for (const method of ['PUT', 'DELETE']) expect(http.callsTo(method, path).map((c) => c.headers['if-match'])).toEqual([version]);
  }
});

test('a provider and a rule that another admin deleted: Save and Delete say so by name, close the dialog, and the row goes (R18-4)', async () => {
  const rows = [
    { entity: 'provider' as const, row: 'Google', noun: 'Provider', save: 'Save', path: `${API}/providers/1`, list: `${API}/providers`, left: [OKTA], text: 'This provider no longer exists' },
    { entity: 'mapping_rule' as const, row: 'Email pattern *@co.com', noun: 'Rule', save: 'Save Rule', path: `${API}/mappings/7`, list: `${API}/mappings`, left: [], text: 'This mapping rule no longer exists' },
  ];
  const user = userEvent.setup();
  view();
  for (const { entity, row, noun, save, path, list, left, text } of rows) {
    http.on('PUT', path, gone(entity));
    http.on('DELETE', path, gone(entity));
    const edit = async () => {
      await user.click(within(await menu(row)).getByRole('menuitem', { name: `Edit ${noun}…` }));
      return screen.findByRole('dialog');
    };
    const dialog = await edit();
    await user.type(within(dialog).getByRole('textbox', { name: noun === 'Rule' ? 'Value' : 'Display Name' }), '!');
    http.on('GET', list, json(left));
    await user.click(within(dialog).getByRole('button', { name: save }));
    expect(await screen.findByText(new RegExp(`^${text}`))).toBeInTheDocument();
    await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
    await waitFor(() => expect(screen.queryByRole('button', { name: `${row} Menu` })).toBeNull());
    // A failure toast stays until closed, and the next one waits behind it.
    await user.click(screen.getByRole('button', { name: 'Close' }));
  }
});

test('Delete of a provider that another admin deleted: the confirmation closes with its sentence, and the row goes (R18-4)', async () => {
  http.on('DELETE', `${API}/providers/2`, gone('provider'));
  const user = userEvent.setup();
  view();
  await user.click(within(await menu('Okta')).getByRole('menuitem', { name: 'Delete Provider…' }));
  const ask = await screen.findByRole('alertdialog');
  http.on('GET', `${API}/providers`, json([GOOGLE]));
  await user.click(within(ask).getByRole('button', { name: 'Delete Provider' }));
  expect(await screen.findByText('This provider no longer exists.')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  await waitFor(() => expect(screen.queryByRole('button', { name: 'Okta Menu' })).toBeNull());
});

test('R51-1: Delete Rule after another admin changed the rule names it, shows the stored rule, and the next press sends its version', async () => {
  let rule: Record<string, unknown> = RULE;
  http.on('GET', `${API}/mappings`, () => json([rule]));
  http.on('DELETE', `${API}/mappings/7`, (req) => () => (req.headers['if-match'] === `"${rule.version as string}"` ? new Response(null, { status: 204 }) : json({ error: 'stale_version', message: 'changed after you loaded it' }, 409)));
  const user = userEvent.setup();
  view();
  await user.click(within(await menu('Email pattern *@co.com')).getByRole('menuitem', { name: 'Delete Rule…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Delete Rule?' });
  rule = { ...RULE, match_value: '*@corp.com', version: 'r2' };
  await user.click(within(ask).getByRole('button', { name: 'Delete Rule' }));
  expect(await within(ask).findByText(/Another admin changed the rule \(match value\) after this page showed it, so nothing was deleted/)).toBeInTheDocument();
  expect(ask).toHaveTextContent('Rule "email matches *@corp.com"');
  await user.click(within(ask).getByRole('button', { name: 'Delete Rule' }));
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  expect(http.callsTo('DELETE', `${API}/mappings/7`).map((c) => c.headers['if-match'])).toEqual(['"r1"', '"r2"']);
});
