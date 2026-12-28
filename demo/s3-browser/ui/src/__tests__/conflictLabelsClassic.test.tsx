/**
 * A conflict line names a field as its page does ("Reference cache size (MiB)"), never
 * as a key turned into words ("Cache size mb"). One map, `fieldLabels.ts`, feeds both.
 */
import { fireEvent, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { CachesPanel } from '../components/advancedPanels';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const SECTION = '/_/api/admin/config/section/advanced';
const at = (body: unknown, etag: string) => new Response(JSON.stringify(body), { status: 200, headers: { 'content-type': 'application/json', etag } });
let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch()
    .on('GET', SECTION, at({ cache_size_mb: 100, metadata_cache_mb: 50 }, '"v1"'))
    .on('POST', `${SECTION}/validate`, json({ ok: true, warnings: [], diff: { advanced: {} } }))
    .on('GET', '/_/api/admin/config', json({ env_overrides: [] }));
});
afterEach(() => vi.unstubAllGlobals());

test('the System conflict lines use the labels of the System page', async () => {
  const user = userEvent.setup();
  renderWithQuery(<CachesPanel />);
  const ref = await screen.findByRole('textbox', { name: 'Reference cache size (MiB)' });
  const meta = screen.getByRole('textbox', { name: 'Metadata cache size (MiB)' });
  fireEvent.change(ref, { target: { value: '450' } });
  fireEvent.change(meta, { target: { value: '90' } });
  // Another tab changes both fields on the server before this tab reviews.
  http.on('GET', SECTION, at({ cache_size_mb: 400, metadata_cache_mb: 300 }, '"v2"'));
  await user.click(await screen.findByRole('button', { name: /Review & apply/ }));
  const dialog = await screen.findByRole('dialog');
  expect(await within(dialog).findByText('System settings · Reference cache size (MiB): on the server now 400, your value 450')).toBeInTheDocument();
  expect(within(dialog).getByText('System settings · Metadata cache size (MiB): on the server now 300, your value 90')).toBeInTheDocument();
});
