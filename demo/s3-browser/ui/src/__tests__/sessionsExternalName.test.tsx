// R28-5: a session of an external provider shows the person (the name of the IAM user behind it), with the provider as secondary text, in both interfaces.
import { screen, within } from '@testing-library/react';
import type { ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import SessionsPanel from '../components/SessionsPanel';
import { groupSessions, sessionMethod, sessionPrincipal, userNamesOf } from '../components/sessionGroups';
import { ToastProvider } from '../kit/Toast';
import { SessionsList } from '../next/SessionsPage';
import { visibleSessions } from '../next/sessionsView';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const SSO = { id: 'sso0000000', ip: '10.0.0.9', age_secs: 60, admin_gui: false, auth: 'external', identity: 'mock-sso2:6', provider: 'mock-sso2', user_id: 6, current: false };
const IAM = { id: 'iam0000000', ip: null, age_secs: 5, admin_gui: true, auth: 'iam', identity: 'AKDANA', provider: null, user_id: null, current: false };
const USERS = [
  { id: 6, name: 'Mock second.user', access_key_id: 'AKEXT6' },
  { id: 3, name: 'Dana-Rossi', access_key_id: 'AKDANA' },
];
const names = userNamesOf(USERS);

describe('the pure rules (both interfaces read them)', () => {
  test('the person, then the provider', () => {
    expect(sessionPrincipal(SSO, names).label).toBe('Mock second.user');
    expect(sessionMethod(SSO)).toBe('External provider: mock-sso2');
    expect(groupSessions([SSO], names)[0]).toMatchObject({ label: 'Mock second.user', method: 'External provider: mock-sso2' });
    expect(visibleSessions([SSO], '', { column: 'age', order: 'ascend' }, 0, names)[0]).toMatchObject({ who: 'Mock second.user', method: 'External provider: mock-sso2' });
  });
  test('an IAM session is as before', () => {
    expect(sessionPrincipal(IAM, names).label).toBe('Dana-Rossi');
    expect(sessionMethod(IAM)).toBe('IAM user');
  });
  test('an unknown user keeps the identity; the identity stays a filter term', () => {
    expect(sessionPrincipal(SSO, userNamesOf([])).label).toBe('mock-sso2:6');
    expect(sessionPrincipal({ ...SSO, user_id: 99 }, names).label).toBe('mock-sso2:6');
    expect(visibleSessions([SSO], 'mock-sso2:6', { column: 'age', order: 'ascend' }, 0, names)).toHaveLength(1);
    expect(visibleSessions([SSO], 'second.user', { column: 'age', order: 'ascend' }, 0, names)).toHaveLength(1);
  });
  test('an access key that equals a user id never names an external session', () => {
    expect(sessionPrincipal(SSO, userNamesOf([{ id: 1, name: 'Wrong', access_key_id: 'mock-sso2:6' }])).label).toBe('mock-sso2:6');
  });
});

describe('in the browser', () => {
  let http: ReturnType<typeof mockFetch>;
  beforeEach(() => {
    http = mockFetch();
    http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [], config_sync_bucket: null }));
    http.on('GET', '/_/api/admin/users', json(USERS));
    http.on('GET', '/_/api/admin/sessions', json({ sessions: [SSO, IAM] }));
  });
  afterEach(() => vi.unstubAllGlobals());

  test('classic: the group is named by the person, the provider is under it', async () => {
    renderWithQuery(<SessionsPanel />);
    const region = await screen.findByRole('region', { name: 'Sessions of Mock second.user' });
    expect(within(region).getByText(/External provider: mock-sso2 · 1 session/)).toBeInTheDocument();
    expect(screen.queryByText('mock-sso2:6')).toBeNull();
  });

  test('next: the Who column holds the person, the provider is under it', async () => {
    const page: ReactElement = <SessionsList search="" navigate={vi.fn()} onSessionExpired={vi.fn()} />;
    renderWithQuery(
      <RouterProvider navigate={vi.fn()}>
        <ToastProvider>{page}</ToastProvider>
      </RouterProvider>,
    );
    const row = (await screen.findByText('Mock second.user')).closest('tr')!;
    expect(within(row).getByText('External provider: mock-sso2')).toBeInTheDocument();
    expect(screen.queryByText('mock-sso2:6')).toBeNull();
  });
});
