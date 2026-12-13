// One frame around both screens of the new interface: one toast region, so an upload result shows once on any screen.
import { readdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { act, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { useState } from 'react';
import { beforeEach, expect, test, vi } from 'vitest';
import { ApiError } from '../errorHandling';
import NextFrame from '../next/NextFrame';
import { useNextUploads } from '../next/useNextUploads';
import { invalidateListBucketsCache } from '../s3client';
import { mockBucketList } from '../test/buckets';
import { json, mockFetch } from '../test/fetchMock';
import { DELETER, showObjectsElement } from '../test/objectsPage';
import { renderWithQuery } from '../test/render';

const { uploads, uploadObject, headObject } = vi.hoisted(() => {
  const uploads: { key: string; resolve: () => void }[] = [];
  return {
    uploads,
    uploadObject: vi.fn((key: string) => new Promise<Record<string, string>>((resolve) => uploads.push({ key, resolve: () => resolve({}) }))),
    headObject: vi.fn(async (key: string): Promise<{ headers: Record<string, string> }> => {
      throw new ApiError(`Not Found ${key}`, 404, 'NotFound');
    }),
  };
});
vi.mock('../s3client', async (importOriginal) => ({ ...(await importOriginal<typeof import('../s3client')>()), uploadObject, headObject }));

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
  await vi.waitFor(() => expect(uploads).toHaveLength(1));
  await user.click(screen.getByRole('button', { name: 'Open Settings' }));
  expect(screen.getByRole('heading', { name: 'Settings' })).toBeInTheDocument();
  act(() => uploads[0].resolve());
  const title = await screen.findByText('“one.txt” uploaded');
  expect(screen.getAllByText('“one.txt” uploaded')).toHaveLength(1);
  expect(document.querySelectorAll('.kit-toast-region')).toHaveLength(1);
  await user.click(within(title.closest('.kit-toast') as HTMLElement).getByRole('button', { name: 'Open Folder' }));
  expect(navigate).toHaveBeenCalledWith(expect.stringMatching(/^\/_\/browse\/releases\/docs\/\?(.*&)?ui=next/));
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
