// R30-3: classic Backends can make an existing backend the default; Remove on the default says what to do first.
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import BackendsPanel from '../components/BackendsPanel';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const SECTION = '/_/api/admin/config/section/storage';
const fs = (name: string) => ({
  name, backend_type: 'filesystem', path: `/var/lib/${name}`, endpoint: null, region: null,
  force_path_style: null, has_credentials: false, encryption: { mode: 'none', has_key: false, shim_active: false },
});

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [], max_delta_ratio: 0.75 }));
  http.on('GET', '/_/api/admin/config/section/advanced', json({}));
  http.on('GET', '/_/api/admin/backends', json({ backends: [fs('one'), fs('two')], default_backend: 'one' }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', SECTION, () => new Response(JSON.stringify({ backends: [{ name: 'one', type: 'filesystem' }, { name: 'two', type: 'filesystem' }] }), {
    status: 200, headers: { 'content-type': 'application/json', etag: '"v1"' },
  }));
  http.on('POST', `${SECTION}/validate`, json({ ok: true, warnings: [] }));
  http.on('PUT', SECTION, () => new Response(JSON.stringify({ ok: true }), { status: 200, headers: { 'content-type': 'application/json', etag: '"v2"' } }));
});
afterEach(() => vi.unstubAllGlobals());

test('a backend that is not the default can be made the default', async () => {
  const user = userEvent.setup();
  renderWithQuery(<BackendsPanel />);
  await user.click(await screen.findByRole('button', { name: 'More actions for backend two' }));
  await user.click(await screen.findByRole('menuitem', { name: /Make default backend/ }));
  await waitFor(() => expect(http.callsTo('PUT', SECTION)).toHaveLength(1));
  expect(http.callsTo('PUT', SECTION)[0].body).toEqual({ default_backend: 'two' });
  expect(http.callsTo('PUT', SECTION)[0].headers['if-match']).toBe('"v1"');
});

test('the default backend offers no make-default and its Remove is off, with the reason', async () => {
  const user = userEvent.setup();
  renderWithQuery(<BackendsPanel />);
  await user.click(await screen.findByRole('button', { name: 'More actions for backend one' }));
  expect(screen.queryByRole('menuitem', { name: /Make default backend/ })).toBeNull();
  const remove = await screen.findByRole('menuitem', { name: /Remove backend/ });
  expect(remove).toHaveAttribute('aria-disabled', 'true');
  expect(remove).toHaveTextContent(/make another backend the default first/i);
});
