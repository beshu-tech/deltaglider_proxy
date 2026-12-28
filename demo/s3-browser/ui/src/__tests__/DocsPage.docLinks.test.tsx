/** R42-1: a link to another doc has a real address, so a new tab and Copy link work. */
import { fireEvent, screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeAll, expect, test, vi } from 'vitest';
import DocsPage from '../components/DocsPage';
import { NavigationContext } from '../NavigationContext';
import { buildDocsBundle } from '../docsBundle';
import NextFrame from '../next/NextFrame';
import NextDocsPage from '../next/DocsPage';
import { docHref } from '../next/docsView';
import { qk } from '../queries/keys';
import { buildViewUrl } from '../urlState';
import { renderWithQuery, testQueryClient } from '../test/render';

beforeAll(() => {
  Element.prototype.scrollTo = () => {};
});

const BUNDLE = buildDocsBundle({
  manifest: { groups: [{ id: 'Start here', tagline: 'Lessons.' }], docs: [{ path: 'readme', group: 'Start here', order: 0 }, { path: 'faq', group: 'Start here', order: 1 }, { path: 'guide', group: 'Start here', order: 2 }] },
  docs: [
    { path: 'readme', content: '# DeltaGlider Proxy\ntext' },
    { path: 'faq', content: '# Common questions\n\n[Read the guide](guide.md#set-up) or [skip](#top).\n\n## Top\n' },
    { path: 'guide', content: '# The guide\n\n## Set up\n' },
  ],
});

const client = () => {
  const c = testQueryClient();
  c.setQueryData(qk.docs(), BUNDLE);
  return c;
};

async function checkLink(navigate: ReturnType<typeof vi.fn>, expected: string) {
  const link = await screen.findByRole('link', { name: 'Read the guide' });
  expect(link.getAttribute('href')).toBe(`${expected}#set-up`);
  // A new-tab click leaves the page alone.
  fireEvent.click(link, { ctrlKey: true });
  fireEvent.click(link, { metaKey: true });
  fireEvent.click(link, { shiftKey: true });
  expect(navigate).not.toHaveBeenCalled();
  // A plain click opens the doc in place.
  await userEvent.click(link);
  expect(navigate).toHaveBeenCalledTimes(1);
}

test('classic: a doc link is a real link; a plain click opens the doc in place', async () => {
  const navigate = vi.fn();
  renderWithQuery(
    <NavigationContext.Provider value={{ navigate, subPath: 'faq' }}>
      <DocsPage docId="faq" />
    </NavigationContext.Provider>,
    { client: client() },
  );
  await checkLink(navigate, buildViewUrl('docs', 'guide'));
});

test('next: a doc link is a real link; a plain click opens the doc in place', async () => {
  const navigate = vi.fn();
  renderWithQuery(
    <NextFrame navigate={navigate} canAdmin>
      <NextDocsPage docId="faq" navigate={navigate} canAdmin onShowShortcuts={() => {}} />
    </NextFrame>,
    { client: client() },
  );
  await checkLink(navigate, docHref('guide'));
});
