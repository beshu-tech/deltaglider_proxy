// UX r7 #17: the empty New Bucket dialog has no "Known after the name" row, and its example name is not a bucket that exists.
import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { expect, test, vi } from 'vitest';
import type { BackendInfo } from '../adminApi';
import { NewBucketDialog } from '../next/BucketDialogs';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const BACKEND = { name: 'hetzner', backend_type: 's3', path: null, endpoint: null, region: null, force_path_style: null, has_credentials: true, encryption: { mode: 'none', has_key: false, shim_active: false } } as BackendInfo;

test('no Encryption row until the name is valid; then the server answer; the example is free', async () => {
  const http = mockFetch();
  http.on('GET', /encryption-preview/, json({ mode: 'none', encrypts: false }));
  renderWithQuery(<NewBucketDialog existing={['releases', 'my-bucket']} backends={[BACKEND]} defaultBackend="hetzner" create={vi.fn()} onClose={vi.fn()} onSessionExpired={vi.fn()} />);
  const dialog = await screen.findByRole('dialog', { name: 'New Bucket' });
  const name = within(dialog).getByRole('textbox', { name: 'Name' });
  expect(name).toHaveAttribute('placeholder', 'my-bucket-2');
  expect(dialog).not.toHaveTextContent('Encryption');
  expect(dialog).not.toHaveTextContent('Known after the name');
  await userEvent.setup().type(name, 'media');
  expect(await within(dialog).findByText('Encryption')).toBeInTheDocument();
});
