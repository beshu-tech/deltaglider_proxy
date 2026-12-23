/** R19-18: a page button is named by its visible number, in every classic table that pages. */
import { readFileSync, readdirSync } from 'node:fs';
import { join } from 'node:path';
import { render, screen } from '@testing-library/react';
import { Pagination } from 'antd';
import { expect, test } from 'vitest';
import { PAGER_LOCALE } from '../components/pagerLocale';

test('with PAGER_LOCALE the name of a page button is its number; without it the name starts with "Page"', () => {
  const { unmount } = render(<Pagination total={100} pageSize={10} />);
  expect(screen.getByTitle('2').querySelector('a')).toHaveAttribute('aria-label', 'Page 2');
  unmount();
  render(<Pagination total={100} pageSize={10} locale={PAGER_LOCALE} />);
  expect(screen.getByTitle('2').querySelector('a')).toHaveAttribute('aria-label', '2');
});

function sources(dir: string): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((e) =>
    e.isDirectory() ? sources(join(dir, e.name)) : /\.tsx$/.test(e.name) ? [join(dir, e.name)] : [],
  );
}

test('every classic table pager passes PAGER_LOCALE', () => {
  const missing: string[] = [];
  let members = 0;
  for (const f of sources(join(__dirname, '..', 'components'))) {
    const src = readFileSync(f, 'utf8');
    for (const m of src.matchAll(/pagination=\{\{|<Pagination\b/g)) {
      members++;
      if (!/PAGER_LOCALE/.test(src.slice(m.index, m.index + 160))) missing.push(f);
    }
  }
  expect(members).toBeGreaterThanOrEqual(3);
  expect(missing).toEqual([]);
});
