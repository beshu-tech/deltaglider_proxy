/** R11-3: a task-list checkbox of a doc is named by the text of its item (axe label). */
import { expect, test } from 'vitest';
import { rehypeDocTaskLabels } from '../docFigures';
import type { HastNode } from '../docTables';

const text = (value: string): HastNode => ({ type: 'text', value });
const el = (tagName: string, children: HastNode[], properties: Record<string, unknown> = {}): HastNode => ({ type: 'element', tagName, properties, children });
const box = () => el('input', [], { type: 'checkbox', disabled: true });

test('a task item names its checkbox by the text after it', () => {
  const input = box();
  const tree: HastNode = { type: 'root', children: [el('ul', [el('li', [input, text(' '), el('code', [text('/_/health')]), text(' returns 200')], { className: ['task-list-item'] })])] };
  rehypeDocTaskLabels()(tree);
  expect(input.properties?.ariaLabel).toBe('/_/health returns 200');
});

test('a nested list text is not part of the name', () => {
  const input = box();
  const inner = el('ul', [el('li', [text('inner')])]);
  rehypeDocTaskLabels()({ type: 'root', children: [el('li', [input, text(' outer'), inner], { className: ['task-list-item'] })] });
  expect(input.properties?.ariaLabel).toBe('outer');
});

test('a checkbox that already has a name and other inputs stay as they are', () => {
  const named = el('input', [], { type: 'checkbox', ariaLabel: 'mine' });
  const other = el('input', [], { type: 'text' });
  rehypeDocTaskLabels()({ type: 'root', children: [el('li', [named, text(' x')]), el('li', [other, text(' y')])] });
  expect(named.properties?.ariaLabel).toBe('mine');
  expect(other.properties?.ariaLabel).toBeUndefined();
});
