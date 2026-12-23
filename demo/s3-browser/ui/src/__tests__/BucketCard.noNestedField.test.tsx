/** R19-17: a bucket row with a name field is not a button; the chevron is. */
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import BucketsPanel from '../components/BucketsPanel';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { eff } from '../test/encryption';

const BACKEND = {
  name: 'hetzner-fsn1', backend_type: 's3', path: null, endpoint: null, region: null, force_path_style: null,
  has_credentials: true, encryption: { mode: 'none', has_key: false, shim_active: false },
};

beforeEach(() => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({
    env_overrides: [], max_delta_ratio: 0.75, backends: [BACKEND], default_backend: 'hetzner-fsn1',
    bucket_policies: { 'r19-bkt': { public: true } },
  }));
  http.on('GET', '/_/api/admin/backends', json({ backends: [BACKEND], default_backend: 'hetzner-fsn1' }));
  http.on('GET', '/_/api/admin/buckets', json({
    buckets: [{ name: 'releases', backend_name: 'hetzner-fsn1', effective_encryption: eff({ backend: 'hetzner-fsn1' }) }],
  }));
  http.on('GET', '/_/api/admin/config/section/storage', json({ buckets: { 'r19-bkt': { public: true } } }));
  http.on('GET', '/_/api/admin/config/section/advanced', json({}));
  http.on('GET', '/_/api/admin/jobs', json({ jobs: [] }));
  http.on('GET', '/_/api/admin/encryption-witness', json(null));
});
afterEach(() => vi.unstubAllGlobals());

test('no card header is a button that holds a field; the draft chevron opens and closes the card', async () => {
  renderWithQuery(<BucketsPanel />);
  const field = await screen.findByLabelText('Bucket name');
  for (const head of document.querySelectorAll('[data-bucket-card] > [role="button"]')) {
    expect(head.querySelector('input,button,a,select,textarea')).toBeNull();
  }
  expect(field.closest('[role="button"]')).toBeNull();
  const chevron = screen.getByRole('button', { name: 'Expand the settings of this bucket' });
  expect(chevron).toHaveAttribute('aria-expanded', 'false');
  await userEvent.setup().click(chevron);
  await waitFor(() => expect(screen.getByRole('button', { name: 'Collapse the settings of this bucket' })).toHaveAttribute('aria-expanded', 'true'));
});
