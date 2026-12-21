// One frame around both screens of the new interface: one toast region, so an upload result shows once on any screen.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { beforeEach, expect, test, vi } from 'vitest';
import NextFrame from '../next/NextFrame';
import { useNextUploads } from '../next/useNextUploads';
import { invalidateListBucketsCache } from '../s3client';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { DELETER, showObjectsElement } from '../test/objectsPage';
import { renderWithQuery } from '../test/render';

const { uploads, uploadObject, firstKeyFrom } = vi.hoisted(() => {
  const uploads: { key: string; resolve: () => void }[] = [];
  return {
    uploads,
    uploadObject: vi.fn((key: string) => new Promise<Record<string, string>>((resolve) => uploads.push({ key, resolve: () => resolve({}) }))),
    firstKeyFrom: vi.fn(async (_bucket: string, _prefix: string): Promise<string | null> => null),
  };
});
vi.mock('../s3client', async (importOriginal) => ({ ...(await importOriginal<typeof import('../s3client')>()), uploadObject, firstKeyFrom, listCommonPrefixes: async () => [] }));

beforeEach(() => {
  uploads.length = 0;
  invalidateListBucketsCache();
  const http = mockFetch();
  mockBucketList(http, ['releases']);
  http.on('GET', '/_/api/admin/storage/status', json({ state: 'healthy', largest_file: 1000 }));
});

/** App's shape: one queue and one frame; the screen inside changes. */
function Harness({ navigate }: { navigate: (url: string) => void }) {
  const queue = useNextUploads();
  const [screenName, setScreen] = useState<'objects' | 'settings'>('objects');
  return (
    <NextFrame uploads={queue} navigate={navigate}>
      <button type="button" onClick={() => setScreen('settings')}>Open Settings</button>
      {screenName === 'objects' ? showObjectsElement(DELETER, { s3: { prefix: 'docs/' }, props: { uploads: queue, navigate } }) : <h1>Settings</h1>}
    </NextFrame>
  );
}

test('an upload batch that ends while Settings is open shows its toast once, and Open Folder opens the folder', async () => {
  const navigate = vi.fn();
  renderWithQuery(<Harness navigate={navigate} />);
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'Upload…' }));
  await user.upload(document.querySelector<HTMLInputElement>('input[type=file]')!, [new File(['x'], 'one.txt')]);
  await user.click(await screen.findByRole('button', { name: 'Upload 1 File' }));
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  // The dialog stays until the name check and its question are answered; the page is inert until then.
  await user.click(await screen.findByRole('button', { name: 'Open Settings' }));
  expect(screen.getByRole('heading', { name: 'Settings' })).toBeInTheDocument();
  act(() => uploads[0].resolve());
  const title = await screen.findByText('“one.txt” uploaded');
  expect(screen.getAllByText('“one.txt” uploaded')).toHaveLength(1);
  expect(document.querySelectorAll('.kit-toast-region')).toHaveLength(1);
  await user.click(within(title.closest('.kit-toast') as HTMLElement).getByRole('button', { name: 'Open Folder' }));
  expect(navigate).toHaveBeenCalledWith(expect.stringMatching(/^\/_\/browse\/releases\/docs\/\?(.*&)?ui=next/));
});

test('a batch that ends in the folder on screen offers no Open Folder', async () => {
  window.history.pushState({}, '', '/_/browse/releases/docs/?ui=next');
  try {
    renderWithQuery(<Harness navigate={vi.fn()} />);
    const user = userEvent.setup();
    await user.click(await screen.findByRole('button', { name: 'Upload…' }));
    await user.upload(document.querySelector<HTMLInputElement>('input[type=file]')!, [new File(['x'], 'two.txt')]);
    await user.click(await screen.findByRole('button', { name: 'Upload 1 File' }));
    await vi.waitFor(() => expect(uploads).toHaveLength(1));
    act(() => uploads[0].resolve());
    const title = await screen.findByText('“two.txt” uploaded');
    expect(within(title.closest('.kit-toast') as HTMLElement).queryByRole('button', { name: 'Open Folder' })).toBeNull();
  } finally {
    window.history.pushState({}, '', '/');
  }
});

// Fix the class: a second provider in a screen would split the region again.
test('src/next mounts the toast region only in NextFrame', () => {
  const dir = join(__dirname, '..', 'next');
  const off = readdirSync(dir)
    .filter((f) => f.endsWith('.tsx') && f !== 'NextFrame.tsx')
    .filter((f) => /<ToastProvider\b/.test(readFileSync(join(dir, f), 'utf8')));
  expect(off).toEqual([]);
  expect(readFileSync(join(dir, 'NextFrame.tsx'), 'utf8')).toMatch(/<ToastProvider\b/);
});

// R7-1: the header's "Bucket total" reads the census; an upload batch of any folder reloads it.
test('an upload batch that ends reloads the totals of its bucket', async () => {
  const { client } = renderWithQuery(<Harness navigate={vi.fn()} />);
  const invalidate = vi.spyOn(client, 'invalidateQueries');
  const user = userEvent.setup();
  await user.click(await screen.findByRole('button', { name: 'Upload…' }));
  await user.upload(document.querySelector<HTMLInputElement>('input[type=file]')!, [new File(['x'], 'three.txt')]);
  await user.click(await screen.findByRole('button', { name: 'Upload 1 File' }));
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  invalidate.mockClear();
  act(() => uploads[0].resolve());
  await screen.findByText('“three.txt” uploaded');
  const keys = invalidate.mock.calls.map(([f]) => JSON.stringify(f?.queryKey));
  expect(keys).toContain(JSON.stringify(['bucket-scans', 'usage']));
  expect(keys).toContain(JSON.stringify(['bucket-usage', 'releases']));
});
