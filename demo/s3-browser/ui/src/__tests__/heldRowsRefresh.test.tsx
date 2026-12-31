import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import { act } from 'react';
import HeldRowsNote from '../components/HeldRowsNote';
import { AdminBanners } from '../next/AdminBanners';
import { queryClient } from '../queries/client';
import { useCreateGroup, useGroups } from '../queries/groups';
import { qk } from '../queries/keys';
import { json, mockFetch } from '../test/fetchMock';
import { renderHookWithQuery, renderWithQuery, testQueryClient } from '../test/render';

const LIST = '/_/api/admin/iam/held';
const BLOCKED = 'Group Engineering does not exist. Create it first, or discard this change.';
const MEMBER = { key: 'group_members:bb', kind: 'membership', label: 'dana in group Engineering', blocked_by: BLOCKED, held_at: '2026-12-31 10:00:00' };
const FREED = { ...MEMBER, blocked_by: null };

function serve() {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1 }));
  http.on('GET', '/_/api/admin/groups', json([]));
  http.on('GET', '/_/api/admin/users', json([]));
  http.on('POST', '/_/api/admin/groups', json({ id: 7, name: 'Engineering', permissions: [], member_ids: [], version: 1 }, 201));
  return http;
}

test('the app client reads the held list again after an IAM list write', async () => {
  queryClient.setQueryData(qk.heldRows.list(), [MEMBER]);
  queryClient.setQueryData(qk.groups.list(), []);
  await queryClient.invalidateQueries({ queryKey: qk.groups.list(), refetchType: 'none' });
  expect(queryClient.getQueryState(qk.heldRows.list())?.isInvalidated).toBe(true);
  queryClient.clear();
});

test('next: a group created after the banner frees the row, with no reload', async () => {
  const http = serve();
  http.on('GET', LIST, json({ rows: [MEMBER] }));
  const client = testQueryClient();
  renderWithQuery(<AdminBanners onSystem={false} onIam onSessionExpired={vi.fn()} />, { client });
  await userEvent.click(await screen.findByRole('button', { name: 'Review…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Kept-Aside Changes' });
  expect(await within(dialog).findByText(BLOCKED)).toBeInTheDocument();
  http.on('GET', LIST, json({ rows: [FREED] }));
  const { result } = renderHookWithQuery(() => ({ create: useCreateGroup(), groups: useGroups() }), client);
  await act(async () => {
    await result.current.create.mutateAsync({ name: 'Engineering', permissions: [] });
  });
  expect(await within(dialog).findByRole('button', { name: 'Restore' })).toBeInTheDocument();
  expect(within(dialog).queryByText(BLOCKED)).toBeNull();
});

test('next: opening the dialog reads the held list again', async () => {
  const http = serve();
  http.on('GET', LIST, json({ rows: [MEMBER] }));
  renderWithQuery(<AdminBanners onSystem={false} onIam onSessionExpired={vi.fn()} />);
  const review = await screen.findByRole('button', { name: 'Review…' });
  const before = http.callsTo('GET', LIST).length;
  await userEvent.click(review);
  await waitFor(() => expect(http.callsTo('GET', LIST).length).toBeGreaterThan(before));
});

test('classic: opening the note reads the held list again', async () => {
  const http = serve();
  http.on('GET', LIST, json({ rows: [MEMBER] }));
  renderWithQuery(<HeldRowsNote />);
  const review = await screen.findByRole('button', { name: 'Review' });
  const before = http.callsTo('GET', LIST).length;
  await userEvent.click(review);
  await waitFor(() => expect(http.callsTo('GET', LIST).length).toBeGreaterThan(before));
});

test('classic: a group created while the dialog is open frees the row', async () => {
  const http = serve();
  http.on('GET', LIST, json({ rows: [MEMBER] }));
  const client = testQueryClient();
  renderWithQuery(<HeldRowsNote />, { client });
  await userEvent.click(await screen.findByRole('button', { name: 'Review' }));
  const dialog = await screen.findByRole('dialog');
  expect(await within(dialog).findByText(BLOCKED)).toBeInTheDocument();
  http.on('GET', LIST, json({ rows: [FREED] }));
  const { result } = renderHookWithQuery(() => ({ create: useCreateGroup(), groups: useGroups() }), client);
  await act(async () => {
    await result.current.create.mutateAsync({ name: 'Engineering', permissions: [] });
  });
  expect(await within(dialog).findByRole('button', { name: 'Restore' })).toBeInTheDocument();
});
