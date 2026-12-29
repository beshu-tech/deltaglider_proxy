/**
 * R19-5: the classic Create backend form checks the name before the endpoint and
 * the connection test, in the order of the API and of the new interface.
 */
import { fireEvent, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import BackendsPanel from '../components/BackendsPanel';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const BACKEND = {
  name: 'minio', backend_type: 's3', path: null, endpoint: 'https://minio.example', region: 'us-east-1',
  force_path_style: true, has_credentials: true, encryption: { mode: 'none', has_key: false, shim_active: false },
};

let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ env_overrides: [], max_delta_ratio: 0.75 }));
  http.on('GET', '/_/api/admin/config/section/advanced', json({}));
  http.on('GET', '/_/api/admin/config/section/storage', json({ backends: [{ name: 'minio', type: 's3' }] }));
  http.on('GET', '/_/api/admin/backends', json({ backends: [BACKEND], default_backend: 'minio' }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/jobs', json({ jobs: [] }));
});
afterEach(() => vi.unstubAllGlobals());

test('a used name is refused before any connection test', async () => {
  const user = userEvent.setup();
  renderWithQuery(<BackendsPanel />);
  await user.click(await screen.findByTestId('backends-add'));
  fireEvent.click(screen.getByRole('radio', { name: 'S3' }));
  await user.type(screen.getByTestId('backend-name'), 'minio');
  await user.type(screen.getByPlaceholderText('https://fsn1.your-objectstorage.com'), 'http://minio.example:9000');
  await user.type(screen.getByPlaceholderText('AKIAIOSFODNN7EXAMPLE'), 'AKIAEXAMPLE');
  await user.type(screen.getByPlaceholderText('wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLE'), 'secret-value');
  await user.click(screen.getByTestId('backend-create'));
  expect(await screen.findByText('A backend named “minio” exists.')).toBeInTheDocument();
  expect(screen.getByTestId('backend-name')).toHaveAttribute('aria-invalid', 'true');
  expect(http.callsTo('POST', '/_/api/admin/test-s3')).toHaveLength(0);
  expect(http.callsTo('POST', '/_/api/admin/backends')).toHaveLength(0);
});

test('a name with a space is refused with the rule', async () => {
  const user = userEvent.setup();
  renderWithQuery(<BackendsPanel />);
  await user.click(await screen.findByTestId('backends-add'));
  await user.type(screen.getByTestId('backend-name'), 'my backend');
  await user.type(screen.getByTestId('backend-path'), '/var/lib/x');
  await user.click(screen.getByTestId('backend-create'));
  expect(await screen.findByText('Remove the spaces. Use letters, digits, dots, dashes and underscores only.')).toBeInTheDocument();
  expect(http.callsTo('POST', '/_/api/admin/backends')).toHaveLength(0);
});
