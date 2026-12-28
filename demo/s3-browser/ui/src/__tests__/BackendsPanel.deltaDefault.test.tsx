// The delta compression default (advanced.max_delta_ratio) on the Backends
// page is a staged section edit: the switch writes nothing until the apply.
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import BackendsPanel from '../components/BackendsPanel';
import { json, mockFetch, versioned } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const ADVANCED = '/_/api/admin/config/section/advanced';

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [], max_delta_ratio: 0.75 }));
  http.on('GET', '/_/api/admin/backends', json({ backends: [], default_backend: 'default' }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/config/section/storage', versioned({}));
  http.on('GET', ADVANCED, versioned({}));
  http.on('POST', `${ADVANCED}/validate`, json({ ok: true, diff: { advanced: { max_delta_ratio: { before: 0.75, after: 0 } } } }));
  http.on('PUT', ADVANCED, json({ ok: true }));
});
afterEach(() => vi.unstubAllGlobals());

test('turning delta compression off is staged, then applied to the advanced section', async () => {
  const user = userEvent.setup();
  renderWithQuery(<BackendsPanel />);
  const toggle = await screen.findByRole('switch', { name: 'Delta compression default' });
  expect(toggle).toBeChecked();
  await user.click(toggle);
  expect(toggle).not.toBeChecked();
  expect(http.callsTo('PUT', ADVANCED)).toHaveLength(0);
  await user.click(screen.getByRole('button', { name: /Review & apply/ }));
  await user.click(await screen.findByRole('button', { name: 'Apply and persist changes' }));
  await waitFor(() => expect(http.callsTo('PUT', ADVANCED)).toHaveLength(1));
  expect(http.callsTo('PUT', ADVANCED)[0].body).toEqual({ max_delta_ratio: 0 });
});
