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
  http.on('GET', '/_/api/whoami', json({ mode: 'iam', user: null }));
});

const view = (search = '', navigate = vi.fn()) =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <AdmissionView search={search} navigate={navigate} onSessionExpired={vi.fn()} />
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
  // demo.rs:385-401 and objects.rs BulkActor::for_session: an admin session's bulk routes skip the rules; presigned URLs go through the S3 router.
  const footer = screen.getByText(/presigned and share links/).closest('.kit-paras') as HTMLElement;
  const paragraphs = [...footer.querySelectorAll('p')].map((p) => p.textContent ?? '');
  expect(paragraphs).toEqual([
    'Rules check every S3 request: S3 clients, presigned and share links (signed requests), and the Objects view.',
    'They do not check Settings, so a rule cannot lock you out of this page.',
    'They do not check the admin API’s object routes for an admin session or with open access: bulk copy, move and delete jobs, ZIP download, full listing and search.',
    'A change applies to the next request, also on open connections. It applies on this proxy only: other instances keep their own rules.',
  ]);
  // R9-12: no sentence of the footer is longer than 30 words.
  for (const sentence of paragraphs.join(' ').split('. ')) expect(sentence.split(/\s+/).length, sentence).toBeLessThanOrEqual(30);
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
  expect(ask).toHaveTextContent(/Requests that match it then get access without authentication through public-zips, or get access without authentication through public-prefix:docs, or are refused by maint, or go to authentication\./);
  expect(ask).toHaveTextContent('Unsigned reads and listings in bucket releases that match public-zips then get access without authentication; before, deny-bad-ips refused them');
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
  expect(within(dialog).getByText(/^A rule that denies or rejects requests needs a condition/)).toBeInTheDocument();
  expect(add).toBeDisabled();
  await user.type(within(dialog).getByRole('textbox', { name: 'Key Pattern' }), '**');
  expect(within(dialog).queryByText(/^A rule that denies or rejects requests needs a condition/)).toBeNull();
  expect(within(dialog).getByText(/^Every S3 request gets a 403 Access Denied answer/)).toBeInTheDocument();
  expect(dialog).toHaveTextContent('These rules never match: 1 public-access rule');
  expect(add).toHaveClass('kit-btn--destructive');
  await user.clear(within(dialog).getByRole('textbox', { name: 'Key Pattern' }));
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
  expect(await within(dialog).findByText(/nothing was saved\. Their change stays: when a request matches\. Your changes are kept/)).toBeInTheDocument();
  expect(within(dialog).getByRole('textbox', { name: 'Bucket' })).toHaveValue('nightly');
  expect(stored.blocks[1]).toEqual({ ...MAINT, match: { bucket: 'nightly' } });
});

test('R55-4 Edit Rule of a rule that another admin removed closes the dialog with the sentence and reads the rules again', async () => {
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('maint')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Rule' });
  stored = { blocks: [BAD_IPS, ZIPS], version: 2 };
  const reads = () => http.callsTo('GET', SECTION).length;
  const before = reads();
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await screen.findByText('The rule maint was removed by another admin, so nothing was saved')).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('dialog', { name: 'Edit Rule' })).toBeNull());
  await waitFor(() => expect(reads()).toBeGreaterThan(before));
  expect(stored.blocks.map((b) => b.name)).toEqual(['deny-bad-ips', 'public-zips']);
  await waitFor(() => expect(screen.queryByRole('button', { name: 'maint Menu' })).toBeNull());
});

const DENY_SECRETS: AdmissionBlock = { name: 'deny-secrets', match: { bucket: 'secrets' }, action: 'deny' };
const OPEN: AdmissionBlock = { name: 'open', match: { path_glob: '**' }, action: 'allow-anonymous' };

test('deleting a deny that shields an allow says what becomes readable; a move that exposes nothing is not destructive', async () => {
  stored = { blocks: [DENY_SECRETS, OPEN], version: 1 };
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('deny-secrets')).getByRole('menuitem', { name: 'Delete Rule…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Delete Rule deny-secrets?' });
  expect(ask).toHaveTextContent('Unsigned reads and listings in bucket secrets that match open then get access without authentication; before, deny-secrets refused them');
  await user.click(within(ask).getByRole('button', { name: 'Cancel' }));
  // Moving the deny below the allow gives the same access: the question is destructive.
  await user.click(within(await openMenu('deny-secrets')).getByRole('menuitem', { name: 'Move Down' }));
  const move = await screen.findByRole('alertdialog', { name: 'Move deny-secrets Down?' });
  expect(move).toHaveTextContent('before, deny-secrets refused them');
  expect(within(move).getByRole('button', { name: 'Move Rule' })).toHaveClass('kit-btn--destructive');
});

test('a move that changes a refusal into another refusal asks, but its button is not destructive', async () => {
  stored = { blocks: [BAD_IPS, { name: 'maint', match: {}, action: { type: 'reject', status: 503 } }], version: 1 };
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('maint')).getByRole('menuitem', { name: 'Move Up' }));
  const move = await screen.findByRole('alertdialog', { name: 'Move maint Up?' });
  expect(within(move).getByRole('button', { name: 'Move Rule' })).not.toHaveClass('kit-btn--destructive');
});

test('Add Rule: an allow rule with no bucket names what becomes readable in every bucket', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Add Rule…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add Rule' });
  await user.type(within(dialog).getByRole('textbox', { name: 'Name' }), 'zip-all');
  await user.type(within(dialog).getByRole('textbox', { name: 'Key Pattern' }), '*.zip');
  await user.click(within(dialog).getByRole('radio', { name: /Allow without authentication/ }));
  expect(dialog).toHaveTextContent('This rule names no bucket: in every bucket, unsigned reads of keys that match *.zip get access without authentication');
  expect(within(dialog).getByRole('button', { name: 'Add Rule' })).toHaveClass('kit-btn--destructive');
});

test('the dialog states what signed means on the server and where the source address comes from', async () => {
  const user = userEvent.setup();
  view();
  await user.click(await screen.findByRole('button', { name: 'Add Rule…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Add Rule' });
  // middleware.rs extract_request_info: an Authorization header or a presigned query; rate_limiter.rs peer_is_trusted_proxy.
  expect(dialog).toHaveTextContent('Any Authorization header or presigned URL');
  expect(dialog).toHaveTextContent('a browser form upload (POST) counts as unsigned');
  expect(dialog).toHaveTextContent('unless DGP_TRUST_PROXY_HEADERS is on and the proxy’s address is in DGP_TRUSTED_PROXY_CIDRS');
  // evaluator.rs bucket_matches: an exact name.
  expect(dialog).toHaveTextContent('The bucket is an exact name: * is a bucket named *');
});

test('Reload and Apply works out the effect again on the new list and asks again when it differs', async () => {
  const c: AdmissionBlock = { name: 'auth-secrets', match: { bucket: 'secrets' }, action: 'continue' };
  stored = { blocks: [c], version: 1 };
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('auth-secrets')).getByRole('menuitem', { name: 'Delete Rule…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Delete Rule auth-secrets?' });
  expect(ask).not.toHaveTextContent('without authentication');
  // Another admin adds an allow below it: the delete now opens bucket secrets.
  stored = { blocks: [c, OPEN], version: 2 };
  await user.click(within(ask).getByRole('button', { name: 'Delete Rule' }));
  await user.click(await screen.findByRole('button', { name: 'Reload and Apply' }));
  const again = await screen.findByRole('alertdialog', { name: 'Delete Rule auth-secrets?' });
  expect(again).toHaveTextContent('Unsigned reads and listings in bucket secrets that match open then get access without authentication; before, auth-secrets sent them to authentication');
  expect(puts().filter((p) => p.headers['if-match'] === '"v2"')).toHaveLength(0);
  await user.click(within(again).getByRole('button', { name: 'Delete Rule' }));
  await waitFor(() => expect(stored.blocks).toEqual([OPEN]));
});

test('an edit refused because the list changed meanwhile shows its effect on the stored list before the next Save', async () => {
  stored = { blocks: [DENY_SECRETS], version: 1 };
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('deny-secrets')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog', { name: 'Edit Rule' });
  const bucket = within(dialog).getByRole('textbox', { name: 'Bucket' });
  await user.clear(bucket);
  await user.type(bucket, 'other');
  // Another admin adds an allow below it: moving the deny off secrets now opens secrets.
  stored = { blocks: [DENY_SECRETS, OPEN], version: 2 };
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await within(dialog).findByText(/nothing was saved\. Your changes are kept: save again/)).toBeInTheDocument();
  // The dialog works out the effect again on the stored list.
  expect(dialog).toHaveTextContent('Unsigned reads and listings in bucket secrets that match open then get access without authentication; before, deny-secrets refused them');
  expect(within(dialog).getByRole('button', { name: 'Save Rule' })).toHaveClass('kit-btn--destructive');
  expect(stored.blocks).toEqual([DENY_SECRETS, OPEN]);
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(stored.blocks).toEqual([{ ...DENY_SECRETS, match: { bucket: 'other' } }, OPEN]));
});

test('with open access, deleting a deny says that its requests then get full access without credentials', async () => {
  // auth.rs:1036-1050: open access serves every request that no deny or reject stops.
  http.on('GET', '/_/api/whoami', json({ mode: 'open', user: null }));
  stored = { blocks: [DENY_SECRETS], version: 1 };
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('deny-secrets')).getByRole('menuitem', { name: 'Delete Rule…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Delete Rule deny-secrets?' });
  expect(ask).toHaveTextContent('Requests that match it then get full access without credentials, because the proxy has open access');
  expect(ask).toHaveTextContent('With open access, requests in bucket secrets that deny-secrets refused then get full access without credentials: read, write and delete');
});

test('Reload and Apply works out the effect with the public-access rules of then', async () => {
  const c: AdmissionBlock = { name: 'auth-site', match: { bucket: 'site' }, action: 'continue' };
  stored = { blocks: [c], version: 1 };
  const user = userEvent.setup();
  view();
  await user.click(within(await openMenu('auth-site')).getByRole('menuitem', { name: 'Delete Rule…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Delete Rule auth-site?' });
  expect(ask).not.toHaveTextContent('without authentication');
  // Meanwhile bucket site gets public access, and another admin saves the rules.
  http.on('GET', '/_/api/admin/config', json({ iam_mode: 'gui', env_overrides: [], bucket_policies: { ...POLICIES, site: { public_prefixes: [''] } } }));
  stored = { blocks: [c], version: 2 };
  await user.click(within(ask).getByRole('button', { name: 'Delete Rule' }));
  await user.click(await screen.findByRole('button', { name: 'Reload and Apply' }));
  const again = await screen.findByRole('alertdialog', { name: 'Delete Rule auth-site?' });
  expect(again).toHaveTextContent('Unsigned reads and listings in bucket site that match public-prefix:site then get access without authentication; before, auth-site sent them to authentication');
  expect(stored.blocks).toEqual([c]);
});

test('R18-2: the filter keeps the rules that match; a move is refused while it hides rules; no match offers Clear Filter', async () => {
  const navigate = vi.fn();
  view('?q=maint', navigate);
  expect(await screen.findByRole('button', { name: 'maint Menu' })).toBeInTheDocument();
  expect(screen.queryByRole('button', { name: 'deny-bad-ips Menu' })).toBeNull();
  const menu = await openMenu('maint');
  expect(within(menu).getByRole('menuitem', { name: 'Move Up' })).toHaveAttribute('aria-disabled', 'true');
  expect(within(menu).getByRole('menuitem', { name: 'Move Down' })).toHaveAttribute('aria-disabled', 'true');
  await userEvent.setup().keyboard('{Escape}');
  await userEvent.setup().type(await screen.findByRole('searchbox', { name: 'Filter rules' }), 'x');
  expect(navigate).toHaveBeenLastCalledWith(expect.stringContaining('q=maintx'), { replace: true });
});

test('R18-2: a filter that matches no rule says so and clears', async () => {
  const navigate = vi.fn();
  view('?q=nothing', navigate);
  expect(await screen.findByText(/No rule name, action, bucket, path, method or address contains “nothing”/)).toBeInTheDocument();
  await userEvent.setup().click(screen.getByRole('button', { name: 'Clear Filter' }));
  expect(navigate).toHaveBeenCalledWith(expect.not.stringContaining('q='), { replace: true });
});
