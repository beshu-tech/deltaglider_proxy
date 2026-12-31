import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeEach, expect, test, vi } from 'vitest';
import { AdminBanners } from '../next/AdminBanners';
import HeldRowsNote from '../components/HeldRowsNote';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const LIST = '/_/api/admin/iam/held';
const RULE = { key: 'group_mapping_rules:aa', kind: 'rule', label: 'Sign-in mapping rule email domain example.com → group Engineering', blocked_by: null, held_at: '2026-12-31 10:00:00' };
const MEMBER = { key: 'group_members:bb', kind: 'membership', label: 'dana in group Engineering', blocked_by: 'Group Engineering does not exist. Create it first, or discard this change.', held_at: '2026-12-31 10:00:00' };
let http: ReturnType<typeof mockFetch>;

beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [] }));
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1 }));
  http.on('GET', LIST, json({ rows: [RULE, MEMBER] }));
});

test('next: the IAM pages show the banner; Review lists one line per row, Restore only where it can run', async () => {
  renderWithQuery(<AdminBanners onSystem={false} onIam onSessionExpired={vi.fn()} />);
  expect(await screen.findByText('2 changes from another node were kept aside because a delete reached them first.')).toBeInTheDocument();
  await userEvent.click(screen.getByRole('button', { name: 'Review…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Kept-Aside Changes' });
  expect(within(dialog).getByText(RULE.label)).toBeInTheDocument();
  expect(within(dialog).getByText(MEMBER.blocked_by)).toBeInTheDocument();
  expect(within(dialog).getAllByRole('button', { name: 'Restore' })).toHaveLength(1);
  http.on('POST', `${LIST}/${encodeURIComponent(RULE.key)}/restore`, () => new Response(null, { status: 204 }));
  await userEvent.click(within(dialog).getByRole('button', { name: 'Restore' }));
  await waitFor(() => expect(http.callsTo('POST', `${LIST}/${encodeURIComponent(RULE.key)}/restore`)).toHaveLength(1));
});

test('next: Discard asks first, then sends the DELETE', async () => {
  http.on('DELETE', `${LIST}/${encodeURIComponent(MEMBER.key)}`, () => new Response(null, { status: 204 }));
  renderWithQuery(<AdminBanners onSystem={false} onIam onSessionExpired={vi.fn()} />);
  await userEvent.click(await screen.findByRole('button', { name: 'Review…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Kept-Aside Changes' });
  await userEvent.click(within(dialog).getAllByRole('button', { name: 'Discard…' })[1]);
  const ask = await screen.findByRole('alertdialog', { name: 'Discard Change?' });
  expect(http.callsTo('DELETE', `${LIST}/${encodeURIComponent(MEMBER.key)}`)).toHaveLength(0);
  await userEvent.click(within(ask).getByRole('button', { name: 'Discard' }));
  await waitFor(() => expect(http.callsTo('DELETE', `${LIST}/${encodeURIComponent(MEMBER.key)}`)).toHaveLength(1));
});

test('next: other pages do not ask for the kept-aside rows', async () => {
  renderWithQuery(<AdminBanners onSystem={false} onSessionExpired={vi.fn()} />);
  await waitFor(() => expect(http.callsTo('GET', '/_/api/admin/config').length).toBeGreaterThan(0));
  expect(http.callsTo('GET', LIST)).toHaveLength(0);
});

test('next: nothing kept aside, no banner', async () => {
  http.on('GET', LIST, json({ rows: [] }));
  renderWithQuery(<AdminBanners onSystem={false} onIam onSessionExpired={vi.fn()} />);
  await waitFor(() => expect(http.callsTo('GET', LIST).length).toBeGreaterThan(0));
  expect(document.querySelector('.kit-banner')).toBeNull();
});

test('classic: the note opens the list; a refused restore shows the server sentence', async () => {
  http.on('POST', `${LIST}/${encodeURIComponent(RULE.key)}/restore`, json({ error: 'conflict', message: 'Provider corp does not exist. Create it first, or discard this change.' }, 409));
  renderWithQuery(<HeldRowsNote />);
  expect(await screen.findByText('2 changes from another node were kept aside because a delete reached them first.')).toBeInTheDocument();
  await userEvent.click(screen.getByRole('button', { name: 'Review' }));
  const dialog = await screen.findByRole('dialog');
  expect(within(dialog).getByText('dana in group Engineering')).toBeInTheDocument();
  await userEvent.click(within(dialog).getByRole('button', { name: 'Restore' }));
  expect(await within(dialog).findByText('Provider corp does not exist. Create it first, or discard this change.')).toBeInTheDocument();
});
