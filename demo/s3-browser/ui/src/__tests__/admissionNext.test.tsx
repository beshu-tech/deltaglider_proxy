import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import type { AdmissionBlock } from '../adminApi';
import { ToastProvider } from '../kit/Toast';
import { AdmissionView } from '../next/AdmissionPage';
import { json, mockFetch, type RecordedRequest } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const SECTION = '/_/api/admin/config/section/admission';
const BAD_IPS: AdmissionBlock = { name: 'deny-bad-ips', match: { source_ip_list: ['203.0.113.5'] }, action: 'deny' };
const MAINT: AdmissionBlock = { name: 'maint', match: { bucket: 'builds' }, action: { type: 'reject', status: 503 } };
const ZIPS: AdmissionBlock = { name: 'public-zips', match: { bucket: 'releases', path_glob: '*.zip' }, action: 'allow-anonymous' };
const POLICIES = { docs: { public_prefixes: ['guides/'] }, private: {} };

let http: ReturnType<typeof mockFetch>;
/** The stored rules and their version: a PUT with the right If-Match stores its list and moves the version. */
let stored: { blocks: AdmissionBlock[]; version: number };
const sectionGet = () => new Response(JSON.stringify(stored.blocks.length ? { blocks: stored.blocks } : {}), { status: 200, headers: { 'content-type': 'application/json', etag: `"v${stored.version}"` } });
const sectionPut = (req: RecordedRequest) => {
  if (req.headers['if-match'] !== `"v${stored.version}"`) return json({ error: 'admission section changed' }, 409);
  stored = { blocks: (req.body as { blocks: AdmissionBlock[] }).blocks, version: stored.version + 1 };
  return new Response(JSON.stringify({ ok: true, warnings: [], requires_restart: false }), { status: 200, headers: { 'content-type': 'application/json', etag: `"v${stored.version}"` } });
};
const puts = () => http.callsTo('PUT', SECTION);
const putNames = (i: number) => (puts()[i].body as { blocks: AdmissionBlock[] }).blocks.map((b) => b.name);

beforeEach(() => {
  stored = { blocks: [BAD_IPS, MAINT, ZIPS], version: 1 };
  http = mockFetch();
  http.on('GET', SECTION, () => sectionGet());
  http.on('PUT', SECTION, (req) => sectionPut(req));
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [], bucket_policies: POLICIES }));
});

const view = () =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <AdmissionView onSessionExpired={vi.fn()} />
      </ToastProvider>
    </RouterProvider>,
  );
const openMenu = async (name: string) => {
  await userEvent.setup().click(await screen.findByRole('button', { name: `${name} Menu` }));
  return screen.findByRole('menu');
};

test('the page shows the rules in the order the proxy checks them, then the public-access rules, and where rules apply', async () => {
  view();
  const rows = await screen.findAllByRole('button', { name: / Menu$/ });
  expect(rows.map((r) => r.getAttribute('aria-label'))).toEqual(['deny-bad-ips Menu', 'maint Menu', 'public-zips Menu']);
  expect(screen.getByText('Deny (403) · from 203.0.113.5')).toBeInTheDocument();
  const pub = screen.getByRole('link', { name: /public-prefix:docs/ });
  expect(pub).toHaveAttribute('href', '/_/admin/storage/buckets/docs?ui=next');
  expect(pub).toHaveTextContent('Unsigned reads and listings · guides/');
  expect(screen.getByText(/but not Settings: a rule cannot lock you out of this page/)).toBeInTheDocument();
  expect(screen.getByText(/on this proxy only: other instances keep their own rules/)).toBeInTheDocument();
});

test('no rule and no public bucket: one placeholder with Add Rule…', async () => {
  stored = { blocks: [], version: 1 };
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [], bucket_policies: {} }));
  view();
  expect(await screen.findByRole('heading', { name: 'No Request Rules' })).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Add Rule…' })).toBeInTheDocument();
});

test('Move Down by keyboard: one PUT with If-Match, the saved order is the shown order, the first and last rows cannot move out', async () => {
  const user = userEvent.setup();
  view();
  expect(within(await openMenu('deny-bad-ips')).getByRole('menuitem', { name: 'Move Up' })).toHaveAttribute('aria-disabled', 'true');
  await user.keyboard('{Escape}');
  expect(within(await openMenu('public-zips')).getByRole('menuitem', { name: 'Move Down' })).toHaveAttribute('aria-disabled', 'true');
  await user.keyboard('{Escape}');
  screen.getByRole('button', { name: 'maint Menu' }).focus();
  await user.keyboard('{Enter}');
  const menu = await screen.findByRole('menu');
  // Keyboard opening focuses the first item.
  await waitFor(() => expect(within(menu).getByRole('menuitem', { name: 'Edit Rule…' })).toHaveFocus());
  await user.keyboard('{ArrowDown}{ArrowDown}');
  expect(within(menu).getByRole('menuitem', { name: 'Move Down' })).toHaveFocus();
  await user.keyboard('{Enter}');
  // Rules of other buckets: no request meets both, so no question.
  await waitFor(() => expect(puts()).toHaveLength(1));
  expect(screen.queryByRole('alertdialog')).toBeNull();
  expect(puts()[0].headers['if-match']).toBe('"v1"');
  expect(putNames(0)).toEqual(['deny-bad-ips', 'public-zips', 'maint']);
  await waitFor(() => expect(screen.getAllByRole('button', { name: / Menu$/ }).map((r) => r.getAttribute('aria-label'))).toEqual(['deny-bad-ips Menu', 'public-zips Menu', 'maint Menu']));
});

test('a second change while the first one saves waits for it and starts from its list: no conflict', async () => {
  // A slow proxy: the version check runs when the PUT arrives, after the delay.
  http.on('PUT', SECTION, (req) => () => new Promise<Response>((r) => setTimeout(() => r(sectionPut(req)), 150)));
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('maint')).getByRole('menuitem', { name: 'Move Down' }));
  await user.click(within(await openMenu('deny-bad-ips')).getByRole('menuitem', { name: 'Delete Rule…' }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Delete Rule' }));
  await waitFor(() => expect(puts()).toHaveLength(2));
  expect(puts().map((p) => p.headers['if-match'])).toEqual(['"v1"', '"v2"']);
  await waitFor(() => expect(stored.blocks.map((b) => b.name)).toEqual(['public-zips', 'maint']));
  expect(screen.queryByText(/This change is not saved/)).toBeNull();
});

test('a rule of no bucket and a rule of one bucket can meet one request: moving them asks', async () => {
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('maint')).getByRole('menuitem', { name: 'Move Up' }));
  expect(await screen.findByRole('alertdialog', { name: 'Move maint Up?' })).toHaveTextContent('A request that matches both maint and deny-bad-ips then gets a 503 answer (maint), not a 403 Access Denied answer (deny-bad-ips)');
  expect(puts()).toHaveLength(0);
});

test('a move that changes the first match asks first and says what changes', async () => {
  stored = { blocks: [{ name: 'allow-all', match: {}, action: 'allow-anonymous' }, { name: 'deny-all', match: {}, action: 'deny' }], version: 1 };
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('deny-all')).getByRole('menuitem', { name: 'Move Up' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Move deny-all Up?' });
  expect(ask).toHaveTextContent('A request that matches both deny-all and allow-all then gets a 403 Access Denied answer (deny-all), not access as the anonymous user, without authentication (allow-all)');
  expect(puts()).toHaveLength(0);
  await user.click(within(ask).getByRole('button', { name: 'Move Rule' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  expect(putNames(0)).toEqual(['deny-all', 'allow-all']);
});

test('Delete Rule says what the matched requests get after it, and removes only that rule', async () => {
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('deny-bad-ips')).getByRole('menuitem', { name: 'Delete Rule…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Delete Rule deny-bad-ips?' });
  expect(ask).toHaveTextContent('Requests that match it are no longer refused here. They go on to the 2 rules below it and the public-access rules, then authentication');
  await user.click(within(ask).getByRole('button', { name: 'Delete Rule' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  expect(putNames(0)).toEqual(['maint', 'public-zips']);
  expect(await screen.findByText('Rule deny-bad-ips deleted')).toBeInTheDocument();
});

test('Add Rule: a rule that matches every request says so in the dialog, its button turns destructive, and it goes last', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Add Rule…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add Rule' });
  const add = within(dialog).getByRole('button', { name: 'Add Rule' });
  expect(add).toBeDisabled();
  await user.type(within(dialog).getByRole('textbox', { name: 'Name' }), 'stop');
  expect(within(dialog).getByText(/^Every S3 request gets a 403 Access Denied answer/)).toBeInTheDocument();
  expect(dialog).toHaveTextContent('These rules never match: 1 public-access rule');
  expect(add).toHaveClass('kit-btn--destructive');
  await user.type(within(dialog).getByRole('textbox', { name: 'Bucket' }), 'scratch');
  expect(within(dialog).queryByText(/^Every S3 request/)).toBeNull();
  await user.click(add);
  await waitFor(() => expect(puts()).toHaveLength(1));
  expect((puts()[0].body as { blocks: AdmissionBlock[] }).blocks).toEqual([BAD_IPS, MAINT, ZIPS, { name: 'stop', match: { bucket: 'scratch' }, action: 'deny' }]);
});

test('Edit Rule changes the rule in its place; the server refusal stays in the dialog', async () => {
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('maint')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Rule' });
  const status = within(dialog).getByRole('textbox', { name: 'Status Code' });
  await user.clear(status);
  await user.type(status, '429');
  http.on('PUT', SECTION, json({ ok: false, error: 'match: invalid path_glob' }, 400));
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await within(dialog).findByRole('alert')).toHaveTextContent('Match: invalid path_glob');
  http.on('PUT', SECTION, (req) => sectionPut(req));
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(puts()).toHaveLength(2));
  expect((puts()[1].body as { blocks: AdmissionBlock[] }).blocks).toEqual([BAD_IPS, { ...MAINT, action: { type: 'reject', status: 429 } }, ZIPS]);
});

test('another admin changed the rules: the edit waits in a banner; Reload and Apply applies it to the new list', async () => {
  const user = userEvent.setup();
  view();
  await screen.findByRole('button', { name: 'maint Menu' });
  // Another admin adds a rule after the page loaded.
  const other: AdmissionBlock = { name: 'other', match: {}, action: 'continue' };
  stored = { blocks: [...stored.blocks, other], version: 2 };
  await user.click(within(await openMenu('maint')).getByRole('menuitem', { name: 'Move Down' }));
  expect(await screen.findByText('This change is not saved: the request rules changed in another tab or by another admin')).toBeInTheDocument();
  expect(stored.blocks.map((b) => b.name)).toEqual(['deny-bad-ips', 'maint', 'public-zips', 'other']);
  await user.click(screen.getByRole('button', { name: 'Reload and Apply' }));
  await waitFor(() => expect(stored.blocks.map((b) => b.name)).toEqual(['deny-bad-ips', 'public-zips', 'maint', 'other']));
});

test('a rule changed elsewhere since the dialog opened is not overwritten', async () => {
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('maint')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Rule' });
  stored = { blocks: [BAD_IPS, { ...MAINT, match: { bucket: 'nightly' } }, ZIPS], version: 2 };
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await user.click(await screen.findByRole('button', { name: 'Reload and Apply' }));
  expect(await screen.findByText('The rule changed or was removed in the meantime, so nothing was saved')).toBeInTheDocument();
  expect(stored.blocks[1]).toEqual({ ...MAINT, match: { bucket: 'nightly' } });
});
