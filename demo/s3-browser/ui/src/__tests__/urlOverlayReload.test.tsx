// R17-I: every URL overlay of the classic admin page survives a direct load, a reload and Forward, and the UI parameter stays.
import { act, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import AccountMenu from '../components/AccountMenu';
import AdminPage from '../components/AdminPage';
import { NavigationContext } from '../NavigationContext';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import { useUrlRouter } from '../useUrlRouter';

beforeEach(() => {
  const http = mockFetch();
  for (const m of ['GET', 'POST']) http.on(m, /./, json({}, 404));
  http.on('GET', '/_/api/whoami', json({ mode: 'iam', user: { name: 'dana', access_key_id: 'AKDANA', is_admin: true, permissions: [] } }));
  http.on('GET', '/_/api/admin/session', json({ valid: true, admin_gui: true }));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/config/section/advanced', json({}));
});
afterEach(() => vi.unstubAllGlobals());

function Harness() {
  const r = useUrlRouter();
  return (
    <NavigationContext.Provider value={{ navigate: r.navigate, subPath: r.subPath }}>
      <AdminPage onBack={() => {}} onShowShortcuts={() => {}} subPath={r.subPath.replace(/^admin\/?/, '')} search={r.search} canAdmin accountMenu={<AccountMenu identityLabel="dana" />} />
    </NavigationContext.Provider>
  );
}

const here = () => window.location.pathname + window.location.search;
const SYSTEM = '/_/admin/system';

test('a direct load of ?modal=yaml opens the import dialog', async () => {
  window.history.replaceState(null, '', `${SYSTEM}?modal=yaml&ui=classic`);
  renderWithQuery(<Harness />);
  expect(await screen.findByText('Import configuration from YAML')).toBeInTheDocument();
});

test('an export dialog reopens from its URL, and the IAM dialog too', async () => {
  window.history.replaceState(null, '', `${SYSTEM}?modal=yaml&mode=export&ui=classic`);
  const first = renderWithQuery(<Harness />);
  expect(await screen.findByText('Export configuration as YAML')).toBeInTheDocument();
  first.unmount();
  window.history.replaceState(null, '', `${SYSTEM}?modal=iam&ui=classic`);
  renderWithQuery(<Harness />);
  expect(await screen.findByText('Import full IAM from YAML')).toBeInTheDocument();
});

test('opening the dialog keeps ui=classic; Back closes it; Forward opens it again', async () => {
  const user = userEvent.setup();
  window.history.replaceState(null, '', '/_/admin/dashboard?ui=classic');
  window.history.pushState(null, '', `${SYSTEM}?ui=classic`);
  renderWithQuery(<Harness />);
  await user.click(await screen.findByRole('button', { name: /Import settings YAML/i }));
  expect(await screen.findByText('Import configuration from YAML')).toBeInTheDocument();
  expect(here()).toContain('ui=classic');
  expect(here()).toContain('modal=yaml');
  await act(async () => { window.history.back(); await new Promise((r) => setTimeout(r, 40)); });
  await waitFor(() => expect(screen.queryByText('Import configuration from YAML')).toBeNull());
  expect(here()).toBe(`${SYSTEM}?ui=classic`);
  await act(async () => { window.history.forward(); await new Promise((r) => setTimeout(r, 40)); });
  expect(await screen.findByText('Import configuration from YAML')).toBeInTheDocument();
  expect(here()).toContain('ui=classic');
});

function Mover({ to }: { to: string }) {
  const r = useUrlRouter();
  return <button onClick={() => r.navigate(to)}>Go</button>;
}

test('the router carries ui=classic to a link that has no ui parameter, and never ui=next', async () => {
  const user = userEvent.setup();
  window.history.replaceState(null, '', '/_/admin/dashboard?ui=classic');
  const a = renderWithQuery(<Mover to="/_/admin/system?job=x" />);
  await user.click(screen.getByRole('button', { name: 'Go' }));
  expect(here()).toBe('/_/admin/system?job=x&ui=classic');
  a.unmount();
  window.history.replaceState(null, '', '/_/admin/dashboard?ui=next');
  renderWithQuery(<Mover to="/_/admin/system?job=x" />);
  await user.click(screen.getByRole('button', { name: 'Go' }));
  expect(here()).toBe('/_/admin/system?job=x');
});
