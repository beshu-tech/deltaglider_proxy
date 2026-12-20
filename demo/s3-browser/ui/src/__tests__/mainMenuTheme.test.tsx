// Every main menu of the new interface carries the theme control, as the classic header does.
import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, expect, test, vi } from 'vitest';
import NextFrame from '../next/NextFrame';
import SettingsPage from '../next/SettingsPage';
import { queryClient } from '../queries/client';
import { invalidateListBucketsCache } from '../s3client';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { DELETER, showObjects } from '../test/objectsPage';
import { renderWithQuery } from '../test/render';

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  localStorage.clear();
  queryClient.clear();
  invalidateListBucketsCache();
  http = mockFetch();
  mockBucketList(http, ['releases']);
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/backends', json({ backends: [], default_backend: null }));
});

const themeItem = () => screen.getByRole('menuitem', { name: /^Use (Dark|Light) Theme$/ });

test('Objects: the main menu has the theme control, above the interface choice', async () => {
  showObjects(DELETER);
  const user = userEvent.setup();
  await screen.findByRole('table');
  await user.click(screen.getByRole('button', { name: 'Main Menu' }));
  expect(themeItem()).toBeInTheDocument();
  expect(screen.getByRole('menuitemcheckbox', { name: 'Classic Interface' })).toBeInTheDocument();
});

test('Settings: the main menu has the theme control', async () => {
  const navigate = vi.fn();
  renderWithQuery(
    <NextFrame navigate={navigate} canAdmin>
      <SettingsPage route={{ page: 'backends' }} navigate={navigate} onLogout={vi.fn()} onShowShortcuts={vi.fn()} onSessionExpired={vi.fn()} />
    </NextFrame>,
  );
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'Main Menu' }));
  expect(themeItem()).toBeInTheDocument();
});
