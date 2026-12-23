// R15-8: the classic import says a refusal once, and shows a warning as a plain sentence.
import { fireEvent, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, expect, test, vi } from 'vitest';
import { YamlImportExportModal } from '../components/YamlImportExportModal';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { warningSentence } from '../next/settingWrite';

afterEach(() => vi.unstubAllGlobals());

const REFUSAL = 'replication.lease_ttl: 99999999999y is longer than the proxy can use. Write a duration such as 30s or 5m';
const HEARTBEAT = 'The replication heartbeat interval (1.5h) must be lower than the replication lease TTL (300s)';

test('a refusal that the warnings repeat shows once, and a heartbeat warning shows as the server words it', async () => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/config/export', () => new Response('x', { headers: { etag: '"v1"' } }));
  http.on('POST', '/_/api/admin/config/validate', json({ ok: false, error: REFUSAL, warnings: [REFUSAL, HEARTBEAT] }));
  const user = userEvent.setup();
  renderWithQuery(<YamlImportExportModal open mode="import" onClose={() => {}} />);
  fireEvent.change(screen.getByRole('textbox', { name: 'YAML to import' }), { target: { value: 'replication:\n  lease_ttl: 99999999999y\n' } });
  await user.click(screen.getByRole('button', { name: 'Validate' }));
  await screen.findByText('Validation error');
  expect(screen.getAllByText(/is longer than the proxy can use/)).toHaveLength(1);
  expect(screen.getByText('1 warning')).toBeInTheDocument();
  expect(screen.getByText('The replication heartbeat interval (1.5h) must be lower than the replication lease TTL (300s)')).toBeInTheDocument();
});

test('a warning sentence keeps an instruction with key=value as it is', () => {
  expect(warningSentence('Set DGP_TRUST_PROXY_HEADERS=true if the proxy is trusted.')).toBe('Set DGP_TRUST_PROXY_HEADERS=true if the proxy is trusted');
});
