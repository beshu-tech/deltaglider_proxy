/** R2-24..26: the docs article: scroll boxes are tab stops while they overflow, empty table headers go, an image is named once. */
import { render, screen } from '@testing-library/react';
import { afterEach, expect, test, vi } from 'vitest';
import DocsArticle from '../components/DocsArticle';
import type { DocEntry } from '../docsBundle';

const doc = (content: string): DocEntry => ({ id: 'x', title: 'X', filename: 'x.md', content, group: 'g', order: 1 });
const article = (content: string) => render(<DocsArticle doc={doc(content)} onDocLink={() => false} onAnchor={() => {}} inlineToc={null} />);

afterEach(() => vi.restoreAllMocks());

/** jsdom has no layout: make every element report a 500 px content in a 100 px box. */
function overflowing() {
  vi.spyOn(HTMLElement.prototype, 'scrollWidth', 'get').mockReturnValue(500);
  vi.spyOn(HTMLElement.prototype, 'clientWidth', 'get').mockReturnValue(100);
}

test('R2-24: a code block and a table that scroll sideways are tab stops with a name', () => {
  overflowing();
  const { container } = article('# T\n\n```yaml\nkey: value\n```\n\n| a | b |\n|---|---|\n| 1 | 2 |\n');
  const pre = container.querySelector('pre') as HTMLElement;
  expect(pre).toHaveAttribute('tabindex', '0');
  // R3-26: the name says its section, so several boxes on a page are told apart.
  expect(pre).toHaveAccessibleName('Code: T');
  expect(screen.getByRole('region', { name: 'Table: T' })).toHaveAttribute('tabindex', '0');
});

test('R2-24: a block that fits is no extra tab stop', () => {
  const { container } = article('# T\n\n```yaml\nkey: value\n```\n');
  expect(container.querySelector('pre')).not.toHaveAttribute('tabindex');
});

test('R2-25: a table whose header cells are all empty has no header row', () => {
  const { container } = article('# T\n\n| | |\n|---|---|\n| key | value |\n');
  expect(container.querySelector('th')).toBeNull();
  expect(screen.getByText('key')).toBeInTheDocument();
});

test('R2-25: a table with a header text keeps its header', () => {
  article('# T\n\n| Name | Value |\n|---|---|\n| key | value |\n');
  expect(screen.getByRole('columnheader', { name: 'Name' })).toBeInTheDocument();
});

test('R2-26: an image is named by its caption once, not by an alt text that repeats it', () => {
  const { container } = article('# T\n\n![Storage analytics: the savings](/_/screenshots/analytics.webp)\n');
  expect(container.querySelector('img')).toHaveAttribute('alt', '');
  expect(screen.getAllByText('Storage analytics: the savings').length).toBeGreaterThan(0);
});

test('R2-27: the title of a doc can take focus when it opens', () => {
  const { container } = article('# Lifecycle rules\n\ntext\n');
  expect(container.querySelector('h1')).toHaveAttribute('tabindex', '-1');
});

test('R11-3: a diagram that scrolls sideways is a tab stop with a name', async () => {
  vi.resetModules();
  vi.doMock('mermaid', () => ({ default: { initialize: () => {}, render: async () => ({ svg: '<svg viewBox="0 0 900 40"></svg>' }) } }));
  overflowing();
  const { default: Article } = await import('../components/DocsArticle');
  const { container } = render(<Article doc={doc('# Flow\n\n```mermaid\ngraph LR\nA-->B\n```\n')} onDocLink={() => false} onAnchor={() => {}} inlineToc={null} />);
  const box = await vi.waitFor(() => {
    const el = container.querySelector('.mermaid-diagram svg')?.parentElement;
    if (!el) throw new Error('no diagram yet');
    return el;
  });
  expect(box).toHaveAttribute('tabindex', '0');
  expect(box).toHaveAccessibleName('Diagram: Flow');
});
