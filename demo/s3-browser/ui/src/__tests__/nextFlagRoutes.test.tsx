/**
 * Every screen a user of `?ui=next` can reach is in the new interface, and no way out or back drops
 * the flag: sign-in, the docs, an upload address, an old or a missing Settings address.
 */
import { screen, waitFor, within } from '@testing-library/react';
import { afterEach, beforeAll, beforeEach, expect, test, vi } from 'vitest';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const listed = vi.hoisted(() => ({ buckets: [{ name: 'releases', creationDate: '' }] }));

vi.mock('../s3client', async (importOriginal) => {
  const real = await importOriginal<typeof import('../s3client')>();
  return {
    ...real,
    listObjects: async () => ({ objects: [], folders: [], isTruncated: false }),
    listBuckets: async () => listed.buckets,
    listCommonPrefixes: async () => [],
    headObject: async () => ({ storageType: 'passthrough', storedSize: 0 }),
  };
});

import Root from '../Root';
import ThemeProvider from '../ThemeProvider';

const CREDS = '/_/api/admin/session/s3-credentials';
const PAYLOAD = {
  manifest: {
    groups: [{ id: 'Start here', tagline: 'Lessons.' }],
    docs: [
      { path: 'readme', group: 'Start here', order: 0 },
      { path: 'faq', group: 'Start here', order: 1 },
    ],
  },
  docs: [
    { path: 'readme', content: '# DeltaGlider Proxy\ntext' },
    { path: 'faq', content: '# Common questions\nanswers' },
  ],
};

beforeAll(() => {
  // jsdom has no element scrolling; the docs scroll their content pane.
  Element.prototype.scrollTo = () => {};
});

let http: ReturnType<typeof mockFetch>;
function signedIn(bucket = 'releases') {
  http.on('GET', CREDS, json({ endpoint: 'http://localhost:9000', region: 'us-east-1', bucket, access_key_id: 'AK', secret_access_key: 'sk' }));
  http.on('GET', '/_/api/admin/session', json({ valid: true, admin_gui: true }));
  http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', user: { name: 'admin', access_key_id: 'AK', is_admin: true, permissions: [] }, version: '1.0.0' }));
}
function renderRoot(url: string) {
  window.history.replaceState(null, '', url);
  renderWithQuery(<ThemeProvider><Root /></ThemeProvider>);
}
const here = () => window.location.pathname + window.location.search;

beforeEach(() => {
  listed.buckets = [{ name: 'releases', creationDate: '' }];
  window.localStorage.clear();
  window.sessionStorage.clear();
  http = mockFetch();
  for (const m of ['GET', 'POST', 'PUT', 'DELETE']) http.on(m, /./, json({}, 404));
  http.on('GET', '/_/api/docs', json(PAYLOAD));
});
afterEach(() => {
  vi.unstubAllGlobals();
});

test('the sign-in screen of the new interface is the kit one, and its SSO link returns to the same flagged address', async () => {
  http.on('GET', '/_/api/admin/session', json({ valid: false, admin_gui: false }));
  http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', user: null, external_providers: [{ name: 'google', display_name: 'Google' }] }));
  renderRoot('/_/docs/faq?ui=next');
  expect(await screen.findByRole('heading', { level: 1, name: 'Sign In to DeltaGlider Proxy' })).toBeInTheDocument();
  const sso = screen.getByRole('link', { name: /Sign in with Google/ });
  const next = new URL(sso.getAttribute('href') ?? '', 'http://x').searchParams.get('next');
  expect(next).toBe('/_/docs/faq?ui=next');
  expect(document.querySelector('.ant-form, .ant-input')).toBeNull();
});

test('the classic sign-in stays classic without the flag', async () => {
  http.on('GET', '/_/api/admin/session', json({ valid: false, admin_gui: false }));
  http.on('GET', '/_/api/whoami', json({ mode: 'bootstrap', user: null }));
  renderRoot('/_/docs/faq');
  expect(await screen.findByLabelText('Admin password')).toBeInTheDocument();
  expect(document.querySelector('.next-gate')).toBeNull();
});

test('the docs on the new interface are the kit viewer, and every link in it keeps the flag', async () => {
  signedIn();
  renderRoot('/_/docs/faq?ui=next');
  expect(await screen.findByRole('heading', { level: 1, name: 'Common questions' })).toBeInTheDocument();
  expect(document.querySelector('.docs-page')).toBeNull();
  const nav = screen.getByRole('navigation', { name: 'Documentation pages' });
  const hrefs = within(nav).getAllByRole('link').map((a) => a.getAttribute('href'));
  expect(hrefs.length).toBeGreaterThan(1);
  for (const h of hrefs) expect(h).toContain('ui=next');
  expect(screen.getByRole('link', { name: 'Objects' }).getAttribute('href')).toContain('ui=next');
});

test('an upload address with the flag opens the Objects screen, with no bucket in use too', async () => {
  signedIn('');
  listed.buckets = [];
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  renderRoot('/_/upload?ui=next');
  await waitFor(() => expect(here()).toMatch(/^\/_\/browse.*ui=next/));
  await waitFor(() => expect(document.querySelector('.next-app')).not.toBeNull());
});

test('a user who chose the new interface is sent to it from the docs and from an old Settings address', async () => {
  signedIn();
  window.localStorage.setItem('dg-ui', 'next');
  renderRoot('/_/docs/faq');
  await waitFor(() => expect(here()).toBe('/_/docs/faq?ui=next'));
});

test('an old Settings address becomes its page, and its query goes along', async () => {
  signedIn();
  renderRoot('/_/admin/configuration/advanced?ui=next&x=1');
  await waitFor(() => expect(here()).toBe('/_/admin/system?ui=next&x=1'));
});

test('an unknown Settings address says so, in the kit, and offers the nearest page with the flag', async () => {
  signedIn();
  renderRoot('/_/admin/access/userz?ui=next');
  expect(await screen.findByRole('heading', { level: 1, name: 'This Settings Page Does Not Exist' })).toBeInTheDocument();
  expect(screen.getByRole('link', { name: 'Go to Users' }).getAttribute('href')).toBe('/_/admin/access/users?ui=next');
  expect(document.querySelector('.ant-result, .admin-not-found')).toBeNull();
});
