// Groups that a mapping rule gives a user show in both UIs: classic user editor, next group page.
import { screen } from '@testing-library/react';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import type { IamGroup, IamUser } from '../adminApi';
import PermissionSummarySection from '../components/PermissionSummarySection';
import { ToastProvider } from '../kit/Toast';
import { GroupDetail } from '../next/GroupsPage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const SSO_RO: IamGroup = {
  id: 5,
  name: 'sso-ro',
  description: '',
  permissions: [{ id: 9, effect: 'Allow', actions: ['read', 'list'], resources: ['r62-data/*'] }],
  member_ids: [],
  created_at: '',
  version: 'g5',
};
const ALICE: IamUser = { id: 7, name: 'alice-6c3073f2670c', access_key_id: 'AK7', enabled: true, created_at: '', permissions: [], group_ids: [], mapped_group_ids: [5], auth_source: 'external', version: 'u7' };

test('classic user editor: a group from a mapping rule shows with its access, not "Not a member of any group"', async () => {
  renderWithQuery(<PermissionSummarySection user={ALICE} permissions={[]} userGroups={[SSO_RO]} />);
  expect(screen.queryByText(/Not a member of any group/)).not.toBeInTheDocument();
  expect(await screen.findByText(/1 rule · 1 member · From a mapping rule/)).toBeInTheDocument();
  expect(screen.getAllByText(/From a mapping rule/).length).toBeGreaterThan(0);
  expect(screen.getByText(/Effective permissions \(0 direct \+ 1 inherited\)/)).toBeInTheDocument();
});

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/groups', json([SSO_RO]));
  http.on('GET', '/_/api/admin/users', json([ALICE]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
});

test('next group page: members from a mapping rule replace the "No members" row', async () => {
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <GroupDetail name="sso-ro" navigate={vi.fn()} onSessionExpired={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );
  expect(await screen.findByText('alice-6c3073f2670c')).toBeInTheDocument();
  expect(screen.getByText('From a mapping rule')).toBeInTheDocument();
  expect(screen.queryByText('No members')).not.toBeInTheDocument();
});
