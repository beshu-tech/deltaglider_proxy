// On a phone the list drops the Stored As and Modified columns; the baseline/delta marker stays under the name.
import { screen, within } from '@testing-library/react';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { invalidateListBucketsCache, setBucket } from '../s3client';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { DELETER, showObjects } from '../test/objectsPage';

const base = { size: 10, lastModified: '2026-12-01T10:00:00.000Z', etag: '"e"', headers: {} };
const objects = [
  { ...base, key: 'app-1.0.zip', storageType: 'delta', isBaseline: true },
  { ...base, key: 'app-1.1.zip', storageType: 'delta' },
  { ...base, key: 'notes.txt', storageType: 'passthrough' },
  { ...base, key: 'odd.bin' },
];

const before = window.innerWidth;
const width = (w: number) => Object.defineProperty(window, 'innerWidth', { configurable: true, value: w });

beforeEach(() => {
  localStorage.clear();
  invalidateListBucketsCache();
  setBucket('releases');
  const http = mockFetch();
  mockBucketList(http, ['releases']);
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
});
afterEach(() => {
  width(before);
  vi.unstubAllGlobals();
});

const rowOf = (name: string) => screen.getByRole('link', { name: new RegExp(name) }).closest('tr, [role=row]') as HTMLElement;

test('at 390 px each object row shows its storage marker under the name; an unknown type shows none', async () => {
  width(390);
  showObjects(DELETER, { s3: { objects, folders: [] } });
  await screen.findByRole('table');
  expect(screen.queryByRole('columnheader', { name: 'Stored As' })).toBeNull();
  expect(within(rowOf('app-1.0.zip')).getByText('Baseline')).toBeInTheDocument();
  expect(within(rowOf('app-1.1.zip')).getByText('Delta')).toBeInTheDocument();
  expect(within(rowOf('notes.txt')).getByText('Original')).toBeInTheDocument();
  expect(within(rowOf('odd.bin')).queryByText('—')).toBeNull();
});

test('on a wide screen the marker is the Stored As column, not a second line under the name', async () => {
  width(1280);
  showObjects(DELETER, { s3: { objects, folders: [] } });
  await screen.findByRole('table');
  expect(screen.getByRole('columnheader', { name: 'Stored As' })).toBeInTheDocument();
  expect(document.querySelector('.next-marked')).toBeNull();
});
