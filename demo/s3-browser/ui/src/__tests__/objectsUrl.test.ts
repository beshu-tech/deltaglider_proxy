import { describe, expect, test } from 'vitest';
import { DEFAULT_SORT, isObjectsSearch, parseSort, sortValue, toBrowseUrl, toObjectsUrl, withObjectsSort } from '../objectsUrl';

describe('objectsUrl', () => {
  test('the ui flag selects the Objects screen', () => {
    expect(isObjectsSearch('?ui=objects')).toBe(true);
    expect(isObjectsSearch('q=x&ui=objects')).toBe(true);
    expect(isObjectsSearch('?ui=classic')).toBe(false);
    expect(isObjectsSearch('')).toBe(false);
  });

  test('sort round-trips through the query; unknown values read as the default', () => {
    expect(parseSort('?sort=size-desc')).toEqual({ column: 'size', order: 'descend' });
    expect(parseSort('?sort=modified-asc')).toEqual({ column: 'modified', order: 'ascend' });
    expect(parseSort('?sort=owner-desc')).toEqual(DEFAULT_SORT);
    expect(parseSort('')).toEqual(DEFAULT_SORT);
    expect(sortValue(DEFAULT_SORT)).toBe('');
    expect(sortValue({ column: 'name', order: 'descend' })).toBe('name-desc');
  });

  test('a browser URL gains the flag and keeps its own sort over the given one', () => {
    expect(toObjectsUrl('/_/browse/b/dir/')).toBe('/_/browse/b/dir/?ui=objects');
    expect(toObjectsUrl('/_/browse/b/?object=k', { column: 'size', order: 'descend' })).toBe('/_/browse/b/?object=k&ui=objects&sort=size-desc');
    expect(toObjectsUrl('/_/browse/b/?sort=name-desc', { column: 'size', order: 'descend' })).toBe('/_/browse/b/?sort=name-desc&ui=objects');
    expect(toObjectsUrl('/_/browse/b/', DEFAULT_SORT)).toBe('/_/browse/b/?ui=objects');
  });

  test('another sort replaces the old one; the default removes it', () => {
    expect(withObjectsSort('/_/browse/b/?ui=objects&sort=size-asc', { column: 'modified', order: 'descend' })).toBe('/_/browse/b/?ui=objects&sort=modified-desc');
    expect(withObjectsSort('/_/browse/b/?ui=objects&sort=size-asc', DEFAULT_SORT)).toBe('/_/browse/b/?ui=objects');
  });

  test('the classic URL of the same place drops the flag and the sort only', () => {
    expect(toBrowseUrl('/_/browse/b/d/?q=x&ui=objects&sort=size-desc&object=k')).toBe('/_/browse/b/d/?q=x&object=k');
    expect(toBrowseUrl('/_/browse/b/?ui=objects')).toBe('/_/browse/b/');
  });
});
