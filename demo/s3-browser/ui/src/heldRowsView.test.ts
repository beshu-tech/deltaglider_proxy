import { readFileSync } from 'node:fs';
import { join } from 'node:path';
import { expect, test } from 'vitest';
import { HELD_ROW_KINDS } from './adminApi/heldRows';
import { heldRowsBannerText } from './heldRowsView';

test('the banner counts the kept-aside changes, and is absent at zero', () => {
  expect(heldRowsBannerText(0)).toBeNull();
  expect(heldRowsBannerText(1)).toBe('1 change from another node was kept aside because a delete reached it first.');
  expect(heldRowsBannerText(2)).toBe('2 changes from another node were kept aside because a delete reached them first.');
});

test('the kinds match the server (Kind::slug in src/config_db/held.rs, plus unreadable)', () => {
  const rust = readFileSync(join(__dirname, '..', '..', '..', '..', 'src', 'config_db', 'held.rs'), 'utf8');
  const slugFn = rust.slice(rust.indexOf('fn slug(self)'), rust.indexOf('fn slug(self)') + 400);
  const server = [...slugFn.matchAll(/Self::\w+ => "(\w+)",/g)].map((m) => m[1]);
  expect(rust).toContain('=> "unreadable"');
  expect([...HELD_ROW_KINDS]).toEqual([...server, 'unreadable']);
});
