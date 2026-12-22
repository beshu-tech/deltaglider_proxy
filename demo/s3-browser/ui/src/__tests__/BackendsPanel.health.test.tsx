/** R3-11: an unavailable backend says its reason once, in one plain sentence, with no doubled full stop. */
import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import BackendsPanel from '../components/BackendsPanel';
import { healthCauseSentence, plainError } from '../plainError';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const DOWN = { status: 'unreachable', detail: '/data/gone: No such file or directory (os error 2)' };

beforeEach(() => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [], max_delta_ratio: 0.75 }));
  http.on('GET', '/_/api/admin/config/section/advanced', json({}));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/config/section/storage', json({}));
  http.on('GET', '/_/api/admin/backends', json({ default_backend: 'default', backends: [{ name: 'default', backend_type: 'filesystem', path: '/data/gone', health: DOWN, encryption: { mode: 'none', has_key: false, shim_active: false } }] }));
  http.on('POST', '/_/api/admin/backends/default/probe', json(DOWN));
});
afterEach(() => vi.unstubAllGlobals());

test('after Test connection the reason shows once, with one full stop', async () => {
  renderWithQuery(<BackendsPanel />);
  await screen.findByText('Backend unavailable');
  await userEvent.setup().click(screen.getByRole('button', { name: /Test connection/ }));
  await screen.findByText('Backend unavailable');
  const card = document.body;
  expect(within(card).getAllByText(/The proxy cannot use \/data\/gone/)).toHaveLength(1);
  expect(card.textContent).not.toContain('..');
});

test('a server cause becomes one plain sentence, not the raw health text', () => {
  expect(healthCauseSentence('endpoint unreachable (/data/gone: No such file or directory (os error 2)) — The proxy cannot reach the backend. Check the endpoint URL, the network and the DNS settings.'))
    .toBe('The proxy cannot use /data/gone: no such file or directory.');
  expect(healthCauseSentence('endpoint unreachable (dns error: failed to lookup address information) — The proxy cannot reach the backend. Check the endpoint URL, the network and the DNS settings.'))
    .toBe('The proxy cannot find the endpoint host name (DNS).');
});

// R9-5: the storage layer's own text of a down backend never reaches a banner.
test('a raw storage error about a down backend becomes a plain sentence, in the cause and in any failure', () => {
  const raw = "Backend unavailable (timed out or unreachable): backend 'minio': list_buckets on bucket '': dispatch failure";
  expect(healthCauseSentence(raw)).toBe('The proxy cannot reach the endpoint.');
  expect(plainError(new Error(raw), 'The listing failed.').text).toBe('The proxy cannot reach the endpoint.');
  expect(healthCauseSentence('some new backend wording: 500')).toBe('The proxy cannot reach the endpoint.');
});
