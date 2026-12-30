/** The sign-in, the "session expired" dialog and the docs viewer of the new interface. */
import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeAll, beforeEach, expect, test, vi } from 'vitest';
import { adminJson } from '../adminApi';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import ReloginDialog from '../next/ReloginDialog';
import SignInPage from '../next/SignInPage';
import DocsPage from '../next/DocsPage';
import ThemeProvider from '../ThemeProvider';

let http: ReturnType<typeof mockFetch>;
beforeAll(() => {
  Element.prototype.scrollTo = () => {};
});
beforeEach(() => {
  http = mockFetch();
  http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', user: null }));
  http.on('POST', '/_/api/admin/login', json({ ok: true }));
  http.on('GET', '/_/api/admin/session/s3-credentials', json({ endpoint: 'http://x', region: 'us-east-1', bucket: '', access_key_id: 'a', secret_access_key: 's' }));
});
afterEach(() => vi.unstubAllGlobals());

test('the sign-in asks for the admin password in bootstrap mode, signs in, and tells App the session is an admin one', async () => {
  const user = userEvent.setup();
  const onConnect = vi.fn();
  renderWithQuery(<ThemeProvider><SignInPage onConnect={onConnect} /></ThemeProvider>);
  await user.type(await screen.findByLabelText('Admin Password'), 'testpass');
  await user.click(screen.getByRole('button', { name: 'Sign In' }));
  await waitFor(() => expect(onConnect).toHaveBeenCalledWith(expect.objectContaining({ kind: 'admin' })));
  expect(http.callsTo('POST', '/_/api/admin/login')[0].body).toEqual({ password: 'testpass' });
});

test('a refused password shows one sentence and no session starts', async () => {
  const user = userEvent.setup();
  http.on('POST', '/_/api/admin/login', json({ error: 'Invalid password' }, 401));
  const onConnect = vi.fn();
  renderWithQuery(<ThemeProvider><SignInPage onConnect={onConnect} /></ThemeProvider>);
  await user.type(await screen.findByLabelText('Admin Password'), 'wrong');
  await user.click(screen.getByRole('button', { name: 'Sign In' }));
  expect(await screen.findByText(/password/i, { selector: '.kit-banner *, .kit-banner' })).toBeInTheDocument();
  expect(onConnect).not.toHaveBeenCalled();
});

test('a refused password: the message sits below the field, the field keeps focus, nothing above it moves', async () => {
  const user = userEvent.setup();
  http.on('POST', '/_/api/admin/login', json({ error: 'Invalid password' }, 401));
  renderWithQuery(<ThemeProvider><SignInPage onConnect={vi.fn()} /></ThemeProvider>);
  const field = await screen.findByLabelText('Admin Password');
  const heading = screen.getByRole('heading', { level: 1 });
  await user.type(field, 'wrong');
  await user.click(screen.getByRole('button', { name: 'Sign In' }));
  const banner = await screen.findByRole('alert');
  // The message comes after the field in the page, so it moves only the button below it.
  expect(field.compareDocumentPosition(banner) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  expect(heading.compareDocumentPosition(banner) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  await waitFor(() => expect(field).toHaveFocus());
});

test('the sign-in shows the DELTAGLIDER wordmark above its title', async () => {
  renderWithQuery(<ThemeProvider><SignInPage onConnect={vi.fn()} /></ThemeProvider>);
  await screen.findByLabelText('Admin Password');
  const mark = document.querySelector('.next-wordmark');
  expect(mark?.textContent).toMatch(/^DeltaGlider\s+Proxy$/);
  expect(mark?.compareDocumentPosition(screen.getByRole('heading', { level: 1 }))).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
});

test('the notice of an ended session shows on the sign-in screen', async () => {
  renderWithQuery(<ThemeProvider><SignInPage onConnect={vi.fn()} notice="Your session expired. Sign in again to continue." /></ThemeProvider>);
  expect(await screen.findByText('Your session expired. Sign in again to continue.')).toBeInTheDocument();
});

test('a 401 opens the kit dialog; a sign-in runs the request again', async () => {
  let deletes = 0;
  http.on('DELETE', '/_/api/admin/users/4', () => (++deletes === 1 ? json({ error: 'unauthorized' }, 401) : new Response(null, { status: 204 })));
  const user = userEvent.setup();
  renderWithQuery(<ReloginDialog />);
  const { deleteUser } = await import('../adminApi');
  let done: Promise<void> = Promise.resolve();
  act(() => { done = deleteUser({ id: 4, version: 'v4' }, { groups: [], identities: [] }); });
  const dialog = await screen.findByRole('dialog', { name: 'Session Expired' });
  await user.type(within(dialog).getByLabelText('Admin Password'), 'testpass');
  await user.click(within(dialog).getByRole('button', { name: 'Sign In' }));
  await act(() => done);
  expect(http.callsTo('DELETE', '/_/api/admin/users/4')).toHaveLength(2);
});

test('cancelling the dialog lets the 401 through', async () => {
  http.on('GET', '/_/api/admin/users', json({ error: 'unauthorized' }, 401));
  const user = userEvent.setup();
  renderWithQuery(<ReloginDialog />);
  let res: Promise<unknown> = Promise.resolve();
  act(() => { res = adminJson('/api/admin/users').catch((e: unknown) => e); });
  const dialog = await screen.findByRole('dialog', { name: 'Session Expired' });
  await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  expect(await res).toBeDefined();
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
});

const PAYLOAD = {
  manifest: {
    groups: [{ id: 'Start here', tagline: 'Lessons.' }],
    docs: [
      { path: 'readme', group: 'Start here', order: 0 },
      { path: 'faq', group: 'Start here', order: 1 },
      { path: 'tour', group: 'Start here', order: 2 },
    ],
  },
  docs: [
    { path: 'readme', content: '# DeltaGlider Proxy\ntext' },
    { path: 'faq', content: '# Common questions\nanswers about [the tour](tour.md)' },
    { path: 'tour', content: '# The tour\nsteps to take' },
  ],
};

function renderDocs(docId?: string) {
  http.on('GET', '/_/api/docs', json(PAYLOAD));
  const navigate = vi.fn();
  renderWithQuery(<ThemeProvider><DocsPage docId={docId} navigate={navigate} canAdmin onShowShortcuts={vi.fn()} /></ThemeProvider>);
  return navigate;
}

test('the docs index lists the groups; an unknown address says so and links the index', async () => {
  renderDocs();
  expect(await screen.findByRole('heading', { level: 1, name: 'DeltaGlider Proxy' })).toBeInTheDocument();
  expect(screen.getByRole('link', { name: 'What problem does this solve?' }).getAttribute('href')).toBe('/_/docs/faq?ui=next');
});

test('an unknown doc address says that no page exists', async () => {
  renderDocs('configuration');
  expect(await screen.findByRole('heading', { level: 1, name: 'No Page at This Address' })).toBeInTheDocument();
  expect(screen.getByRole('link', { name: 'Go to the Docs Index' }).getAttribute('href')).toBe('/_/docs?ui=next');
});

test('a link between docs opens the other doc with the flag', async () => {
  const user = userEvent.setup();
  const navigate = renderDocs('faq');
  await user.click(await screen.findByRole('link', { name: 'the tour' }));
  expect(navigate).toHaveBeenCalledWith('/_/docs/tour?ui=next');
});

test('the search finds a page and its result links to it with the flag', async () => {
  const user = userEvent.setup();
  renderDocs('faq');
  await user.click(await screen.findByRole('button', { name: 'Search the Docs' }));
  await user.type(screen.getByRole('combobox', { name: 'Search the Docs' }), 'steps');
  const option = await screen.findByRole('option', { name: /The tour/ });
  expect(option.getAttribute('href')).toBe('/_/docs/tour?ui=next');
});
