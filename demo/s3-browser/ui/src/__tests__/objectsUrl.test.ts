import { describe, expect, test } from 'vitest';
import { DEFAULT_SORT, isFolderOnScreen, parseSort, sortValue, toBrowseUrl, toObjectsUrl, withObjectsSort } from '../objectsUrl';

describe('objectsUrl', () => {
  test('sort round-trips through the query; unknown values read as the default', () => {
    expect(parseSort('?sort=size-desc')).toEqual({ column: 'size', order: 'descend' });
    expect(parseSort('?sort=modified-asc')).toEqual({ column: 'modified', order: 'ascend' });
    expect(parseSort('?sort=owner-desc')).toEqual(DEFAULT_SORT);
    expect(parseSort('')).toEqual(DEFAULT_SORT);
    expect(sortValue(DEFAULT_SORT)).toBe('');
    expect(sortValue({ column: 'name', order: 'descend' })).toBe('name-desc');
  });

  test('a browser URL gains the flag and keeps its own sort over the given one', () => {
    expect(toObjectsUrl('/_/browse/b/dir/')).toBe('/_/browse/b/dir/?ui=next');
    expect(toObjectsUrl('/_/browse/b/?object=k', { column: 'size', order: 'descend' })).toBe('/_/browse/b/?object=k&sort=size-desc&ui=next');
    expect(toObjectsUrl('/_/browse/b/?sort=name-desc', { column: 'size', order: 'descend' })).toBe('/_/browse/b/?sort=name-desc&ui=next');
    expect(toObjectsUrl('/_/browse/b/', DEFAULT_SORT)).toBe('/_/browse/b/?ui=next');
  });

  test('another sort replaces the old one; the default removes it', () => {
    expect(withObjectsSort('/_/browse/b/?ui=next&sort=size-asc', { column: 'modified', order: 'descend' })).toBe('/_/browse/b/?ui=next&sort=modified-desc');
    expect(withObjectsSort('/_/browse/b/?ui=next&sort=size-asc', DEFAULT_SORT)).toBe('/_/browse/b/?ui=next');
  });

  test('the classic URL of the same place drops the flag and the sort only', () => {
    expect(toBrowseUrl('/_/browse/b/d/?q=x&ui=next&sort=size-desc&object=k')).toBe('/_/browse/b/d/?q=x&object=k');
    expect(toBrowseUrl('/_/browse/b/?ui=next')).toBe('/_/browse/b/');
  });
});

describe('isFolderOnScreen', () => {
  test('true only on the Objects screen of that bucket and folder', () => {
    expect(isFolderOnScreen('/_/browse/releases/docs/', 'releases', 'docs/')).toBe(true);
    expect(isFolderOnScreen('/_/browse/releases/', 'releases', '')).toBe(true);
    expect(isFolderOnScreen('/_/browse/releases/docs/sub/', 'releases', 'docs/')).toBe(false);
    expect(isFolderOnScreen('/_/browse/other/docs/', 'releases', 'docs/')).toBe(false);
    expect(isFolderOnScreen('/_/admin/storage', 'releases', '')).toBe(false);
    expect(isFolderOnScreen('/', 'releases', 'docs/')).toBe(false);
  });
});
