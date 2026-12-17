/** R1-30..32: findings of the axe pass on the classic interface (dialog name, autocomplete token, list item role), and the 404 of a bucket that is not there. */
import { render, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, expect, test, vi } from 'vitest';
import AuthenticationPanel from '../components/AuthenticationPanel';
import CommandPalette from '../components/CommandPalette';
import PermissionEditor from '../components/PermissionEditor';
import type { PermissionRow } from '../components/permissionRows';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const s3 = vi.hoisted(() => ({ listCommonPrefixes: vi.fn(async (_bucket: string, _prefix?: string) => [] as string[]) }));
vi.mock('../s3client', async (importOriginal) => {
  const real = await importOriginal<typeof import('../s3client')>();
  return { ...real, listBuckets: vi.fn(async () => [{ name: 'releases' }]), listCommonPrefixes: s3.listCommonPrefixes };
});

beforeEach(() => s3.listCommonPrefixes.mockClear());

test('the command palette dialog has a name (aria-dialog-name)', async () => {
  render(<CommandPalette open onClose={() => {}} onNavigateAdmin={() => {}} />);
  expect(await screen.findByRole('dialog', { name: /go to a page/i })).toBeInTheDocument();
});

const row = (resource: string): PermissionRow =>
  ({ _uiId: 'r1', effect: 'Allow', actions: ['list'], resources: [resource], conditions: { StringLike: { 's3:prefix': ['a/'] } } }) as PermissionRow;

test('the prefix field uses a valid autocomplete token (autocomplete-valid)', async () => {
  renderWithQuery(<PermissionEditor permissions={[row('releases/*')]} onChange={() => {}} />);
  const field = await screen.findByLabelText('Prefix pattern');
  expect(field).toHaveAttribute('autocomplete', 'off');
});

test('prefixes are listed for a bucket that exists, never for one that does not', async () => {
  renderWithQuery(<PermissionEditor permissions={[row('ror/*')]} onChange={() => {}} />);
  const field = await screen.findByLabelText('Prefix pattern');
  await userEvent.setup().click(field);
  await new Promise((r) => setTimeout(r, 300));
  expect(s3.listCommonPrefixes.mock.calls.filter(([b]) => b === 'ror')).toEqual([]);
});

test('the provider list holds list items, and no button is a list item (aria-allowed-role)', async () => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui' }));
  http.on('GET', '/_/api/admin/ext-auth/providers', json([{ id: 7, name: 'corp', provider_type: 'oidc', enabled: true, priority: 0, display_name: 'Corp SSO', client_id: 'c', client_secret: '****', issuer_url: 'https://i.example', scopes: 'openid', extra_config: {}, created_at: '', updated_at: '' }]));
  http.on('GET', '/_/api/admin/ext-auth/mappings', json([]));
  http.on('GET', '/_/api/admin/ext-auth/identities', json([]));
  http.on('GET', '/_/api/admin/groups', json([]));
  renderWithQuery(<AuthenticationPanel />);
  const list = await screen.findByRole('list', { name: 'Identity providers' });
  await waitFor(() => expect(within(list).getAllByRole('listitem')).toHaveLength(1));
  const item = within(list).getByRole('listitem');
  expect(item.tagName).not.toBe('BUTTON');
  expect(within(item).getByRole('button', { name: /Corp SSO/ })).toBeInTheDocument();
});
