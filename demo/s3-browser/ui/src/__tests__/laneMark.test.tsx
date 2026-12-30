// A snapshot the page keeps while writes of its own are queued: its write follows them, whether or not the lane has drained.
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import type { ReactElement } from 'react';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { GroupDetail } from '../next/GroupsPage';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch, type RecordedRequest } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const GROUPS = '/_/api/admin/groups';
const USERS = '/_/api/admin/users';
const STALE = () => json({ error: 'stale_version', message: 'the group changed after you loaded it, so nothing was saved' }, 409);
const ENG = { id: 1, name: 'engineering', description: '', permissions: [], member_ids: [3], created_at: '', version: 'g1' };
const u = (id: number, name: string, groups: number[]) => ({ id, name, access_key_id: `AK${id}`, enabled: true, created_at: '2026-12-01 10:00:00', permissions: [], group_ids: groups, version: `u${id}` });
const CI = u(3, 'ci-uploader', [1]);
const DANA = u(4, 'dana', []);

let http: ReturnType<typeof mockFetch>;
const store = { group: { ...ENG } as Record<string, unknown>, users: [CI, DANA] as Array<Record<string, unknown>> };
let serial = 0;

/** The group PUT as the proxy answers it: If-Match must be the stored version, and every change moves it. */
const applyPut = (req: RecordedRequest) => {
  if (req.headers['if-match'] !== `"${String(store.group.version)}"`) return STALE();
  const b = req.body as { add_member_ids?: number[]; remove_member_ids?: number[]; description?: string };
  const members = new Set([...(store.group.member_ids as number[]), ...(b.add_member_ids ?? [])]);
  (b.remove_member_ids ?? []).forEach((id) => members.delete(id));
  store.group = { ...store.group, ...(b.description !== undefined ? { description: b.description } : {}), member_ids: [...members].sort((x, y) => x - y), version: `gm${++serial}` };
  return json(store.group);
};

/** A route that holds its first answer until `release` runs. */
function holdFirst(method: string, path: string, answer: (req: RecordedRequest) => Response) {
  let release!: () => void;
  const gate = new Promise<void>((r) => (release = r));
  let first = true;
  http.on(method, path, (req) => () => {
    const wait = first ? gate : Promise.resolve();
    first = false;
    return wait.then(() => answer(req));
  });
  return release;
}

beforeEach(() => {
  http = mockFetch();
  mockBucketList(http);
  serial = 0;
  store.group = { ...ENG };
  store.users = [CI, DANA];
  http.on('GET', GROUPS, () => json([store.group]));
  http.on('GET', USERS, () => json(store.users));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/policies', json([]));
});

const screenOf = (ui: ReactElement) =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>{ui}</ToastProvider>
    </RouterProvider>,
  );
const groupPuts = () => http.callsTo('PUT', `${GROUPS}/1`);

test('a description typed while a member removal is in flight is saved after the removal answered: no refusal as another admin', async () => {
  const user = userEvent.setup();
  const release = holdFirst('PUT', `${GROUPS}/1`, applyPut);
  screenOf(<GroupDetail name="engineering" navigate={vi.fn()} onSessionExpired={vi.fn()} />);
  const field = await screen.findByRole('textbox', { name: 'Description' });
  await user.click(screen.getByRole('button', { name: 'Remove ci-uploader' }));
  await waitFor(() => expect(groupPuts()).toHaveLength(1));
  await user.click(field);
  await user.keyboard('Build team');
  release();
  await waitFor(() => expect(store.group.member_ids).toEqual([]));
  await user.keyboard('{Enter}');
  await waitFor(() => expect(store.group.description).toBe('Build team'));
  expect(groupPuts().map((c) => c.headers['if-match'])).toEqual(['"g1"', '"gm1"']);
  expect(screen.queryByText(/Another admin changed/)).toBeNull();
});
