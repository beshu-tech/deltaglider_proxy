// #215 item 1: the folder filter matches base names, and a filter over a cut listing says it is partial.
import { screen } from '@testing-library/react';
import { beforeEach, describe, expect, test } from 'vitest';
import { filterByName, filterNote, LISTED_ENTRIES } from '../next/objectsView';
import { invalidateListBucketsCache } from '../s3client';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { DELETER, showObjects } from '../test/objectsPage';
import type { S3Object } from '../types';

const obj = (key: string): S3Object => ({ key, size: 1, lastModified: '2026-12-01T10:00:00.000Z' }) as S3Object;

describe('filterByName', () => {
  test('in releases/v1/ the query v1 keeps only names that hold v1', () => {
    const out = filterByName(['releases/v1/v1-docs/', 'releases/v1/assets/'], [obj('releases/v1/app-v1.tar'), obj('releases/v1/app.tar'), obj('releases/v1/notes.txt')], 'releases/v1/', 'V1');
    expect(out.folders).toEqual(['releases/v1/v1-docs/']);
    expect(out.objects.map((o) => o.key)).toEqual(['releases/v1/app-v1.tar']);
  });
  test('no query: everything', () => {
    const out = filterByName(['a/b/'], [obj('a/c')], 'a/', '');
    expect(out.folders).toEqual(['a/b/']);
    expect(out.objects).toHaveLength(1);
  });
});

describe('filterNote', () => {
  test('a filter over a cut listing is partial, with or without a match', () => {
    expect(LISTED_ENTRIES).toBe(10_000);
    expect(filterNote({ q: 'v9', truncated: true, shown: 0 })).toEqual({
      kind: 'none-partial',
      title: 'No Match in the Listed Entries',
      text: 'No name in the first 10,000 entries of this folder holds “v9”. The folder has more entries, and the filter does not see them',
    });
    expect(filterNote({ q: 'v9', truncated: true, shown: 3 })).toEqual({ kind: 'partial', text: 'Partial result: the filter sees only the first 10,000 entries of this folder' });
  });
  test('a complete listing: a plain no-match, or nothing to say; a cut listing with no filter says where it stops', () => {
    expect(filterNote({ q: 'v9', truncated: false, shown: 0 })?.kind).toBe('none');
    expect(filterNote({ q: 'v9', truncated: false, shown: 2 })).toBeNull();
    expect(filterNote({ q: '', truncated: true, shown: 2 })).toEqual({ kind: 'cut', text: 'The listing shows the first 10,000 entries of this folder' });
    expect(filterNote({ q: '', truncated: false, shown: 0 })).toBeNull();
  });
});

describe('the Objects screen', () => {
  beforeEach(() => {
    invalidateListBucketsCache();
    const http = mockFetch();
    mockBucketList(http, ['releases']);
    http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
  });

  test('the listing the hook filtered by full key: only base names stay', async () => {
    showObjects(DELETER, { s3: { prefix: 'releases/v1/', searchQuery: 'v1', objects: [obj('releases/v1/app-v1.tar'), obj('releases/v1/app.tar')], folders: [] } });
    expect(await screen.findByRole('link', { name: 'app-v1.tar' })).toBeInTheDocument();
    expect(screen.queryByRole('link', { name: 'app.tar' })).toBeNull();
  });

  test('a cut folder with no match never says No Results Found', async () => {
    showObjects(DELETER, { s3: { prefix: 'releases/v1/', searchQuery: 'v9', objects: [obj('releases/v1/app.tar')], folders: [], isTruncated: true } });
    expect(await screen.findByText('No Match in the Listed Entries')).toBeInTheDocument();
    expect(screen.queryByText('No Results Found')).toBeNull();
  });

  test('a cut folder with matches says the result is partial', async () => {
    showObjects(DELETER, { s3: { prefix: 'releases/v1/', searchQuery: 'app', objects: [obj('releases/v1/app.tar')], folders: [], isTruncated: true } });
    expect(await screen.findByText('Partial result: the filter sees only the first 10,000 entries of this folder')).toBeInTheDocument();
  });
});
