/**
 * "Add rule" used to POST an empty email_glob rule at once, so a page left
 * without saving kept an empty rule on the server. Now the new rule is a
 * local draft: nothing is sent until Save rules, and Save rules refuses a
 * draft with no pattern.
 */
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import AuthenticationPanel from '../components/AuthenticationPanel';
import { gone, json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const provider = {
  id: 7, name: 'corp', provider_type: 'oidc', enabled: true, priority: 0, display_name: 'Corp SSO',
  client_id: 'cid', client_secret: '****', issuer_url: 'https://idp.acme.example', scopes: 'openid email',
  extra_config: {}, created_at: '', updated_at: '', version: 'p1',
};
const engineering = { id: 3, name: 'Engineering', description: '', permissions: [], member_ids: [], created_at: '', updated_at: '', version: 'g1' };

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui' }));
  http.on('GET', '/_/api/admin/ext-auth/providers', json([provider]));
  http.on('GET', '/_/api/admin/ext-auth/mappings', json([]));
  http.on('GET', '/_/api/admin/ext-auth/identities', json([]));
  http.on('GET', '/_/api/admin/groups', json([engineering]));
});
afterEach(() => vi.unstubAllGlobals());

const chooseGroup = async (user: ReturnType<typeof userEvent.setup>) => {
  await user.click(screen.getByRole('combobox', { name: 'Assign to group' }));
  await user.click(await screen.findByTitle('Engineering'));
};

test('a new rule starts with no group: Save rules refuses it until a group is chosen', async () => {
  const user = userEvent.setup();
  renderWithQuery(<AuthenticationPanel />);
  await user.click(await screen.findByRole('button', { name: /Add rule/ }));
  await user.type(await screen.findByRole('textbox', { name: 'Match value' }), '*@acme.example');
  expect(screen.getByText('Choose a group')).toBeInTheDocument();
  await user.click(screen.getByRole('button', { name: 'Save rules' }));
  expect(await screen.findByText('Choose a group in every new rule, or remove the rule.')).toBeInTheDocument();
  expect(http.callsTo('POST', '/_/api/admin/ext-auth/mappings')).toHaveLength(0);
});

test('Add rule creates nothing on the server until Save rules', async () => {
  http.on('POST', '/_/api/admin/ext-auth/mappings', json({ id: 11, provider_id: null, priority: 0, match_type: 'email_glob', match_field: 'email', match_value: '*@acme.example', group_id: 3, created_at: '' }));
  const user = userEvent.setup();
  renderWithQuery(<AuthenticationPanel />);
  await user.click(await screen.findByRole('button', { name: /Add rule/ }));
  const pattern = await screen.findByRole('textbox', { name: /Match value|Pattern/i });
  expect(http.callsTo('POST', '/_/api/admin/ext-auth/mappings')).toHaveLength(0);

  // An empty draft is refused, not saved.
  await user.click(screen.getByRole('button', { name: 'Save rules' }));
  expect(http.callsTo('POST', '/_/api/admin/ext-auth/mappings')).toHaveLength(0);

  await user.type(pattern, '*@acme.example');
  await chooseGroup(user);
  await user.click(screen.getByRole('button', { name: 'Save rules' }));
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/ext-auth/mappings')).toHaveLength(1));
  expect(http.callsTo('POST', '/_/api/admin/ext-auth/mappings')[0].body).toMatchObject({
    match_type: 'email_glob',
    match_value: '*@acme.example',
    group_id: 3,
  });
});

test('two edited rules, the second one stale: the first is not sent again, and the second shows the stored rule', async () => {
  const rule = (id: number, value: string, version: string) => ({ id, provider_id: null, priority: 0, match_type: 'email_glob', match_field: 'email', match_value: value, group_id: 3, created_at: '', version });
  const path = (id: number) => `/_/api/admin/ext-auth/mappings/${id}`;
  http.on('GET', '/_/api/admin/ext-auth/mappings', json([rule(1, '*@a.example', 'a1'), rule(2, '*@b.example', 'b1')]));
  http.on('PUT', path(1), json(rule(1, '*@a.example1', 'a2')));
  http.on('PUT', path(2), json({ error: 'stale_version', message: 'the mapping rule changed after you loaded it' }, 409));
  const user = userEvent.setup();
  renderWithQuery(<AuthenticationPanel />);
  await user.type(await screen.findByDisplayValue('*@a.example'), '1');
  await user.type(screen.getByDisplayValue('*@b.example'), '1');
  http.on('GET', '/_/api/admin/ext-auth/mappings', json([rule(1, '*@a.example1', 'a2'), rule(2, '*@theirs.example', 'b2')]));
  await user.click(screen.getByRole('button', { name: 'Save rules' }));
  expect(await screen.findByDisplayValue('*@theirs.example')).toBeInTheDocument();
  expect(screen.getByDisplayValue('*@a.example1')).toBeInTheDocument();
  expect(http.callsTo('PUT', path(1)).map((c) => c.headers['if-match'])).toEqual(['"a1"']);
  expect(http.callsTo('PUT', path(2)).map((c) => c.headers['if-match'])).toEqual(['"b1"']);
  // Nothing is left to save.
  expect(screen.queryByRole('button', { name: 'Save rules' })).toBeNull();
});

test.each(['saved', 'deleted'])('a %s draft leaves nothing to save', async (how) => {
  const created = { id: 11, provider_id: null, priority: 0, match_type: 'email_glob', match_field: 'email', match_value: '*@acme.example', group_id: 3, created_at: '', version: 'r1' };
  http.on('POST', '/_/api/admin/ext-auth/mappings', () => {
    http.on('GET', '/_/api/admin/ext-auth/mappings', json([created]));
    return json(created);
  });
  const user = userEvent.setup();
  renderWithQuery(<AuthenticationPanel />);
  await user.click(await screen.findByRole('button', { name: /Add rule/ }));
  await user.type(await screen.findByRole('textbox', { name: /Match value|Pattern/i }), '*@acme.example');
  if (how === 'saved') await chooseGroup(user);
  if (how === 'saved') await user.click(screen.getByRole('button', { name: 'Save rules' }));
  else {
    await user.click(screen.getByRole('button', { name: /^More actions for mapping rule/ }));
    await user.click(await screen.findByText('Delete rule…'));
    await user.click(await screen.findByRole('button', { name: 'Delete rule' }));
  }
  await waitFor(() => expect(screen.queryByRole('button', { name: 'Save rules' })).toBeNull());
  expect(http.callsTo('POST', '/_/api/admin/ext-auth/mappings')).toHaveLength(how === 'saved' ? 1 : 0);
});

test('R18-4 classic: Save rules on a rule deleted elsewhere names it and leaves no unsaved edit behind', async () => {
  const RULE = { id: 11, provider_id: null, priority: 0, match_type: 'email_glob', match_field: 'email', match_value: '*@acme.example', group_id: 3, created_at: '', version: 'r1' };
  let rules: unknown[] = [RULE];
  http.on('GET', '/_/api/admin/ext-auth/mappings', () => json(rules));
  http.on('PUT', '/_/api/admin/ext-auth/mappings/11', () => {
    rules = [];
    return gone('mapping_rule');
  });
  const user = userEvent.setup();
  renderWithQuery(<AuthenticationPanel />);
  await user.type(await screen.findByRole('textbox', { name: 'Match value' }), 'x');
  await user.click(screen.getByRole('button', { name: 'Save rules' }));
  expect(await screen.findByText('This mapping rule no longer exists.')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('button', { name: 'Save rules' })).toBeNull());
});

test('R49-4 a pattern that is not a regular expression: the sentence stands at the field, not in a toast', async () => {
  const stored = { id: 1, provider_id: null, priority: 0, match_type: 'email_regex', match_field: 'email', match_value: '.*@a', group_id: 3, created_at: '', version: 'a1' };
  http.on('GET', '/_/api/admin/ext-auth/mappings', json([stored]));
  http.on('PUT', '/_/api/admin/ext-auth/mappings/1', json({ error: 'invalid email_regex pattern: .*@a(' }, 400));
  const user = userEvent.setup();
  renderWithQuery(<AuthenticationPanel />);
  const field = await screen.findByDisplayValue('.*@a');
  await user.type(field, '(');
  await user.click(screen.getByRole('button', { name: 'Save rules' }));
  await waitFor(() => expect(field).toHaveAccessibleDescription('This is not a valid regular expression.'));
  expect(field).toHaveAttribute('aria-invalid', 'true');
  expect(screen.getAllByText('This is not a valid regular expression.')).toHaveLength(1);
  await user.type(field, 'x');
  expect(field).not.toHaveAttribute('aria-invalid', 'true');
  expect(screen.queryByText('This is not a valid regular expression.')).toBeNull();
});
