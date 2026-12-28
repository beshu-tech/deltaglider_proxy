/**
 * R46-2: a conflict line starts with the title of its page ("Credentials & mode"), read from one map (PAGE_TITLES).
 */
import { fireEvent, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test, vi } from 'vitest';
import CredentialsModePanel from '../components/CredentialsModePanel';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const SECTION = '/_/api/admin/config/section/access';
const at = (body: unknown, etag: string) => new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json', etag } });
afterEach(() => vi.unstubAllGlobals());

test('the Credentials conflict line starts with the page title, not "Access"', async () => {
  const user = userEvent.setup();
  const http = mockFetch()
    .on('GET', SECTION, at({ iam_mode: 'gui', access_key_id: 'AK0' }, '"v1"'))
    .on('POST', `${SECTION}/validate`, json({ ok: true, warnings: [], diff: { access: {} } }))
    .on('GET', '/_/api/admin/config', json({ auth_enabled: true, env_overrides: [], access_key_id: 'AK0' }))
    .on('GET', '/_/api/admin/users', json([]));
  renderWithQuery(<CredentialsModePanel />);
  const field = await screen.findByRole('textbox', { name: 'Access key ID' });
  fireEvent.change(field, { target: { value: 'MINE' } });
  http.on('GET', SECTION, at({ iam_mode: 'gui', access_key_id: 'AK2' }, '"v2"'));
  await user.click(await screen.findByRole('button', { name: /Review & apply/ }));
  const dialog = await screen.findByRole('dialog');
  expect(await within(dialog).findByText(/^Credentials & mode · Access key ID: on the server now /)).toBeInTheDocument();
  expect(within(dialog).queryByText(/^Access ·/)).toBeNull();
});
