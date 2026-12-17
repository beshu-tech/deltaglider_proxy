import { render, screen } from '@testing-library/react';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import IamSourceBanner from '../components/IamSourceBanner';
import { ToastProvider } from '../kit/Toast';
import { ExternalAuthView } from '../next/ExternalAuthPage';
import { GroupsList } from '../next/GroupsPage';
import { UsersList } from '../next/UsersPage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const API = '/_/api/admin/ext-auth';
let http: ReturnType<typeof mockFetch>;

beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/users', json([]));
  http.on('GET', '/_/api/admin/groups', json([]));
  http.on('GET', '/_/api/admin/policies', json([]));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', `${API}/providers`, json([]));
  http.on('GET', `${API}/mappings`, json([]));
  http.on('GET', `${API}/identities`, json([]));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
});

const shell = (ui: React.ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );
const pages: [string, () => React.ReactElement, RegExp][] = [
  ['Users', () => <UsersList search="" navigate={vi.fn()} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />, /^Users live in the encrypted database/],
  ['Groups', () => <GroupsList search="" navigate={vi.fn()} onSessionExpired={vi.fn()} creating={false} onCreatingChange={vi.fn()} />, /^Groups live in the encrypted database/],
  ['External Authentication', () => <ExternalAuthView onSessionExpired={vi.fn()} />, /^OAuth providers \+ mapping rules live in the encrypted database/],
];

test.each(pages)('%s: in GUI mode a note says the data lives in the database and links to the backup on the System page', async (_name, page, text) => {
  shell(page());
  const note = await screen.findByTestId('iam-source-note');
  expect(note).toHaveTextContent(text);
  expect(note).not.toHaveTextContent('iam_mode');
  expect(screen.getByRole('link', { name: 'System page' })).toHaveAttribute('href', '/_/admin/system?ui=next');
});

test.each(pages)('%s: in declarative mode the read-only strip shows and the database note does not', async (_name, page) => {
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'declarative', env_overrides: [] }));
  shell(page());
  expect(await screen.findByText(/^Read-only: the YAML configuration owns/)).toBeInTheDocument();
  expect(screen.queryByTestId('iam-source-note')).toBeNull();
});

test('the classic strip shows no YAML path as text; the key rides in the hover title', () => {
  render(<IamSourceBanner iamMode="gui" resource="users" />);
  const note = screen.getByRole('note');
  expect(note).not.toHaveTextContent('iam_mode');
  expect(note).toHaveAttribute('title', 'YAML key: access.iam_mode: gui');
});

test('both interfaces say the same words', async () => {
  render(<IamSourceBanner iamMode="gui" resource="users" />);
  expect(screen.getByRole('note')).toHaveTextContent('Users live in the encrypted database, not YAML. To export them, download a backup on the System page.');
  shell(pages[0][1]());
  expect((await screen.findByTestId('iam-source-note')).textContent).toContain('Users live in the encrypted database, not YAML. To export them, download a backup on the System page.');
});
