// R51: what a held press asks a tick for, by LINKED_FIELDS.
import { expect, test } from 'vitest';
import { linkedChanges } from '../next/heldRow';

const c = (path: string) => ({ path, label: path });

test('turning a destination on asks a tick for a changed receiver, events or objects; never for its own field or a free one', () => {
  const changed = [c('url'), c('headers\u0000X-Beta'), c('select\u0000prefix'), c('events'), c('enabled'), c('name'), c('icon_emoji')];
  expect(linkedChanges(['enabled'], changed).map((x) => x.path)).toEqual(['url', 'headers\u0000X-Beta', 'select\u0000prefix', 'events']);
});

test('a press with no linked field asks no tick', () => {
  expect(linkedChanges([], [c('url'), c('select\u0000prefix')])).toEqual([]);
});
