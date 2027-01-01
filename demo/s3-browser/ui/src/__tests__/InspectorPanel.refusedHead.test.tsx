/** R61-1: a HEAD refused by a `reject` rule shows the rule's text and no storage facts, in the classic pane as in next. */
import { render, screen } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import InspectorPanel from '../components/InspectorPanel';
import DetailsPane from '../next/DetailsPane';
import { initFromSession } from '../s3client';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import type { S3Object } from '../types';

const row: S3Object = { key: 'mixed/m1.txt', size: 120, lastModified: '2026-12-01T10:00:00.000Z', etag: '"e"', headers: {} };
const TEXT = 'Planned maintenance window.';

beforeEach(async () => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/session/s3-credentials', json({ endpoint: 'http://proxy.test', region: 'us-east-1', access_key_id: 'ak', secret_access_key: 'sk', bucket: 'releases' }));
  http.on('HEAD', /^\/releases\/mixed\/m1\.txt/, () => new Response(null, { status: 503, headers: { 'x-deltaglider-reject-message': 'Planned%20maintenance%20window', 'retry-after': '5' } }));
  await initFromSession();
});
afterEach(() => vi.unstubAllGlobals());

test('the classic pane names the refusal and invents no storage fact', async () => {
  renderWithQuery(<InspectorPanel canList={false} bucket="releases" object={row} onClose={() => {}} onDeleted={() => {}} hasAdminSession={false} />);
  expect(await screen.findByText(new RegExp(TEXT))).toBeInTheDocument();
  expect(screen.queryByText(/Savings/)).toBeNull();
  expect(screen.queryByText('binary/octet-stream')).toBeNull();
  expect(screen.queryByTestId('inspector-savings')).toBeNull();
});

test('the next pane names the same refusal, with the same words', async () => {
  render(<DetailsPane bucket="releases" object={row} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} deleteBlock={null} onDelete={vi.fn()} />);
  expect(await screen.findByText(new RegExp(TEXT))).toBeInTheDocument();
});
