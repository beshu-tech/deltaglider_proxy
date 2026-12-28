/**
 * UX hunt r45, R45-2: the radio groups of Credentials and System, and the tables of the
 * rule lists and the event log, have accessible names in the classic interface.
 */
import { render, screen } from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import CredentialsModePanel from '../components/CredentialsModePanel';
import { LoggingPanel } from '../components/advancedPanels';
import NamedTable from '../components/NamedTable';
import RecordList from '../components/jobs/RecordList';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

afterEach(() => vi.unstubAllGlobals());

test('Credentials names its two radio groups', async () => {
  const http = mockFetch();
  http.on('GET', '/_/api/admin/config/section/access', json({ iam_mode: 'gui' }));
  http.on('GET', '/_/api/admin/config', json({ auth_enabled: true, env_overrides: [] }));
  http.on('GET', '/_/api/admin/users', json([]));
  renderWithQuery(<CredentialsModePanel />);
  expect(await screen.findByRole('radiogroup', { name: 'IAM mode' })).toBeInTheDocument();
  expect(screen.getByRole('radiogroup', { name: 'S3 authentication mode' })).toBeInTheDocument();
  expect(screen.getAllByRole('radiogroup').filter((g) => !g.getAttribute('aria-label'))).toEqual([]);
});

test('System names its log level radio group', async () => {
  mockFetch().on('GET', '/_/api/admin/config/section/advanced', json({ log_level: 'warn' })).on('GET', '/_/api/admin/config', json({ env_overrides: [] }));
  renderWithQuery(<LoggingPanel />);
  expect(await screen.findByRole('radiogroup', { name: 'Log level' })).toBeInTheDocument();
});

test('the rule and run lists name their table', () => {
  render(<RecordList label="Replication rules" rows={[{ id: 'a' }]} rowKey={(r) => r.id} empty={null} columns={[{ key: 'a', label: 'Name', track: '1fr', render: (r) => r.id }]} />);
  expect(screen.getByRole('table', { name: 'Replication rules' })).toBeInTheDocument();
});

test('the event log table has a name', () => {
  render(<NamedTable label="Event log" rowKey="id" dataSource={[{ id: 1 }]} columns={[{ title: 'Id', dataIndex: 'id' }]} />);
  expect(screen.getByRole('table', { name: 'Event log' })).toBeInTheDocument();
});
