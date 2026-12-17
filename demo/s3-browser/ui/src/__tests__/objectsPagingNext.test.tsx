// R1-75: a folder of hundreds of entries draws a page of rows at a time.
import { screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import { invalidateListBucketsCache, setBucket } from '../s3client';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { DELETER, showObjects } from '../test/objectsPage';

beforeEach(() => {
  localStorage.clear();
  invalidateListBucketsCache();
  setBucket('releases');
  const http = mockFetch();
  mockBucketList(http, ['releases']);
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
});
afterEach(() => vi.unstubAllGlobals());

const many = Array.from({ length: 450 }, (_, i) => ({ key: `report-${i}.json`, size: 10, lastModified: '2026-12-01T10:00:00.000Z', storageType: 'passthrough', etag: '"e"', headers: {} }));

test('450 entries draw 200 rows, and Show 200 More draws the next page', async () => {
  showObjects(DELETER, { s3: { objects: many, folders: [] } });
  const table = await screen.findByRole('table');
  expect(within(table).getAllByRole('row')).toHaveLength(201);
  expect(screen.getByText('Showing 200 of 450 entries')).toBeInTheDocument();
  await userEvent.click(screen.getByRole('button', { name: 'Show 200 More' }));
  expect(within(table).getAllByRole('row')).toHaveLength(401);
  expect(screen.getByText('Showing 400 of 450 entries')).toBeInTheDocument();
  await userEvent.click(screen.getByRole('button', { name: 'Show 50 More' }));
  expect(within(table).getAllByRole('row')).toHaveLength(451);
  expect(screen.queryByText(/^Showing \d+ of/)).toBeNull();
});
