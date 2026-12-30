// R54-2 (a failed description save keeps the typed text) and R54-3 (the rename refusal names the member change).
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { GroupDetail } from '../next/GroupsPage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const GROUPS = '/_/api/admin/groups';
const ENG = { id: 1, name: 'engineering', description: 'Old text', permissions: [], member_ids: [3], created_at: '', version: 'g1' };
const u = (id: number, name: string, groups: number[]) => ({ id, name, access_key_id: `AK${id}`, enabled: true, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: groups, version: `u${id}` });

let http: ReturnType<typeof mockFetch>;
let group: Record<string, unknown>;

beforeEach(() => {
  http = mockFetch();
  group = { ...ENG };
  http.on('GET', GROUPS, () => json([group]));
  http.on('GET', '/_/api/admin/users', json([u(3, 'ci-uploader', [1]), u(4, 'dana', [])]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
});

const page = () =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <GroupDetail name="engineering" navigate={vi.fn()} onSessionExpired={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );

test('R54-3 Rename after another admin added a member: the refusal names who joined, not "member ids"', async () => {
  http.on('PUT', `${GROUPS}/1`, json({ error: 'stale_version', message: 'the group changed after you loaded it, so nothing was saved' }, 409));
  const user = userEvent.setup();
  page();
  await user.click(await screen.findByRole('button', { name: 'Rename Group…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Rename Group engineering' });
  group = { ...group, member_ids: [3, 4], version: 'g2' };
  await user.type(within(dialog).getByRole('textbox'), '2');
  await user.click(within(dialog).getByRole('button', { name: 'Rename' }));
  expect(await within(dialog).findByText(/Their change stays: members: dana joined/)).toBeInTheDocument();
  expect(dialog.textContent).not.toMatch(/member ids/);
});

test('R54-2 a description save that fails keeps the typed text in the field, with its Retry toast', async () => {
  http.on('PUT', `${GROUPS}/1`, () => Promise.reject(new TypeError('Failed to fetch')));
  const user = userEvent.setup();
  page();
  const field = await screen.findByRole('textbox', { name: 'Description' });
  await user.clear(field);
  await user.type(field, 'Build team{Enter}');
  expect(await screen.findByRole('button', { name: 'Retry' })).toBeInTheDocument();
  await waitFor(() => expect(http.callsTo('PUT', `${GROUPS}/1`)).toHaveLength(1));
  expect(screen.getByRole('textbox', { name: 'Description' })).toHaveValue('Build team');
});
