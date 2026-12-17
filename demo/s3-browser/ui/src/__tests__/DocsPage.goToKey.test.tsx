/** R1-40: in the docs of the new interface, Ctrl+K opens the docs search, not Go To. */
import { screen } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { beforeAll, expect, test, vi } from 'vitest';
import { buildDocsBundle } from '../docsBundle';
import NextFrame from '../next/NextFrame';
import NextDocsPage from '../next/DocsPage';
import { qk } from '../queries/keys';
import { renderWithQuery, testQueryClient } from '../test/render';

beforeAll(() => {
  Element.prototype.scrollTo = () => {};
});

const BUNDLE = buildDocsBundle({
  manifest: { groups: [{ id: 'Start here', tagline: 'Lessons.' }], docs: [{ path: 'readme', group: 'Start here', order: 0 }, { path: 'faq', group: 'Start here', order: 1 }] },
  docs: [
    { path: 'readme', content: '# DeltaGlider Proxy\ntext' },
    { path: 'faq', content: '# Common questions\nanswers' },
  ],
});

test('Ctrl+K opens the search of the docs, and no Go To palette', async () => {
  const client = testQueryClient();
  client.setQueryData(qk.docs(), BUNDLE);
  const navigate = vi.fn();
  renderWithQuery(
    <NextFrame navigate={navigate} canAdmin>
      <NextDocsPage navigate={navigate} canAdmin onShowShortcuts={() => {}} />
    </NextFrame>,
    { client },
  );
  await screen.findByRole('heading', { level: 1 });
  await userEvent.setup().keyboard('{Control>}k{/Control}');
  expect(await screen.findByRole('dialog', { name: 'Search the Docs' })).toBeInTheDocument();
  expect(screen.queryByRole('dialog', { name: 'Go To' })).toBeNull();
});
