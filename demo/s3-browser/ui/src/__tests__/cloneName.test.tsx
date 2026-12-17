// R1-06: Duplicate asks for a name first; nothing is created until the name is confirmed.
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import GroupsPanel from '../components/GroupsPanel';
import UsersPanel from '../components/UsersPanel';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

let http: ReturnType<typeof mockFetch>;
const alice = { id: 1, name: 'alice', access_key_id: 'AKA', enabled: true, created_at: '2026-01-01', permissions: [], group_ids: [], version: 'v1' };
const devs = { id: 7, name: 'devs', description: '', permissions: [], member_ids: [], version: 'v1' };
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/groups', json([devs]));
  http.on('GET', '/_/api/admin/users', json([alice]));
  http.on('GET', /^\/_\/api\/admin\/buckets/, json({ buckets: [] }));
});
afterEach(() => vi.unstubAllGlobals());

test('Duplicate user asks for a name, refuses a taken one, and sends the chosen name', async () => {
  http.on('POST', '/_/api/admin/users/1/clone', json({ ...alice, id: 2, name: 'bob', access_key_id: 'AKB', secret_access_key: 's' }));
  const user = userEvent.setup();
  renderWithQuery(<UsersPanel />);
  await user.click(await screen.findByRole('button', { name: 'Duplicate alice with fresh credentials' }));
  const dialog = await screen.findByRole('dialog', { name: /Duplicate user alice/ });
  expect(http.callsTo('POST', '/_/api/admin/users/1/clone')).toHaveLength(0);
  const name = screen.getByRole('textbox', { name: 'Name of the copy' });
  expect(name).toHaveValue('alice-copy');
  await user.clear(name);
  await user.type(name, 'alice');
  expect(dialog).toHaveTextContent('A user named alice exists');
  expect(screen.getByRole('button', { name: 'Duplicate user' })).toBeDisabled();
  await user.clear(name);
  await user.type(name, 'bob{Enter}');
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/users/1/clone')).toHaveLength(1));
  expect(http.callsTo('POST', '/_/api/admin/users/1/clone')[0].body).toMatchObject({ name: 'bob' });
});

test('Duplicate group asks for a name first; Cancel creates nothing', async () => {
  const user = userEvent.setup();
  renderWithQuery(<GroupsPanel />);
  await user.click(await screen.findByRole('button', { name: 'Duplicate group devs' }));
  await screen.findByRole('dialog', { name: /Duplicate group devs/ });
  expect(http.callsTo('POST', '/_/api/admin/groups/7/clone')).toHaveLength(0);
  await user.click(screen.getByRole('button', { name: 'Cancel' }));
  expect(http.callsTo('POST', '/_/api/admin/groups/7/clone')).toHaveLength(0);
});

// R2-07: the suggested name is valid when the source has spaces or is long.
test('the suggested copy name is valid for a source with spaces and for a 64 character one', async () => {
  const { iamNameError, suggestCopyName } = await import('../userName');
  expect(suggestCopyName('ROR Staff', [])).toBe('ROR-Staff-copy');
  expect(suggestCopyName('alice', ['alice-copy'])).toBe('alice-copy2');
  const long = 'x'.repeat(64);
  const suggested = suggestCopyName(long, []);
  expect([...suggested]).toHaveLength(64);
  expect(suggested.endsWith('-copy')).toBe(true);
  for (const s of [suggested, suggestCopyName('a b c', [])]) expect(iamNameError(s)).toBeNull();
});
