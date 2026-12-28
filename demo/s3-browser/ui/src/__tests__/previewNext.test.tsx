// Preview in the details pane: text, JSON and images, on request, capped, user content only as text or <img>.
import { render, screen, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import DetailsPane from '../next/DetailsPane';
import { previewLimitText } from '../components/filePreviewMode';
import { ApiError } from '../errorHandling';
import { mockFetch } from '../test/fetchMock';
import type { S3Object } from '../types';

const { getPresignedUrl, headObject, downloadObject } = vi.hoisted(() => ({
  getPresignedUrl: vi.fn(async (key: string) => `https://proxy/wf/${encodeURIComponent(key)}?X-Amz-Expires=300`),
  headObject: vi.fn(async () => ({ headers: {} })),
  downloadObject: vi.fn<(key: string, bucket: string, signal?: AbortSignal) => Promise<Blob>>(),
}));
vi.mock('../s3client', async (importOriginal) => ({ ...(await importOriginal<typeof import('../s3client')>()), getPresignedUrl, headObject, downloadObject }));

const obj = (key: string, size = 40): S3Object => ({ key, size, lastModified: '2026-12-01T10:00:00.000Z', etag: '', headers: {} });

beforeEach(() => {
  mockFetch();
  downloadObject.mockReset();
});
afterEach(() => vi.unstubAllGlobals());

/** The Preview group of the pane: its heading's section. */
function previewGroup(): HTMLElement {
  return screen.getByRole('heading', { name: 'Preview' }).closest('section')!;
}

function pane(o: S3Object) {
  return render(<DetailsPane bucket="releases" object={o} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} deleteBlock={null} onDelete={vi.fn()} />);
}

test('a text file loads only on request, and shows markup as text', async () => {
  downloadObject.mockResolvedValue(new Blob(['<script>window.pwned = 1</script>\nplain']));
  pane(obj('notes.txt'));
  const group = previewGroup();
  expect(downloadObject).not.toHaveBeenCalled();
  await userEvent.setup().click(within(group).getByRole('button', { name: 'Show Preview' }));
  const text = await within(group).findByRole('region', { name: 'Contents of notes.txt' });
  expect(text).toHaveTextContent('<script>window.pwned = 1</script> plain');
  expect(document.querySelector('script')).toBeNull();
  expect(downloadObject).toHaveBeenCalledWith('notes.txt', 'releases', expect.any(AbortSignal));
  expect((window as unknown as { pwned?: number }).pwned).toBeUndefined();
});

test('JSON is shown indented', async () => {
  downloadObject.mockResolvedValue(new Blob(['{"a":[1,2]}']));
  pane(obj('a.json'));
  await userEvent.setup().click(screen.getByRole('button', { name: 'Show Preview' }));
  const text = await screen.findByRole('region', { name: 'Contents of a.json' });
  expect(text.textContent).toBe('{\n  "a": [\n    1,\n    2\n  ]\n}');
});

test('an image is an <img> of the 300 s link, with the file name as its text', async () => {
  pane(obj('logo.svg'));
  await userEvent.setup().click(screen.getByRole('button', { name: 'Show Preview' }));
  const img = await screen.findByRole('img', { name: 'logo.svg' });
  expect(getPresignedUrl).toHaveBeenCalledWith('logo.svg', 'releases', 300);
  expect(img).toHaveAttribute('src', 'https://proxy/wf/logo.svg?X-Amz-Expires=300');
  expect(document.querySelector('object, iframe, embed')).toBeNull();
});

test.each([
  ['a text file over 512 KiB', 'big.txt', 512 * 1024 + 1, 'Previews show text files up to 512 KiB. Download the file to see it'],
  ['an image over 10 MiB', 'big.png', 10 * 1024 * 1024 + 1, 'Previews show images up to 10 MiB. Download the file to see it'],
])('%s says it is too large, with no request', (_case, key, size, text) => {
  pane(obj(key, size));
  const group = previewGroup();
  expect(within(group).getByText('Too Large to Preview')).toBeInTheDocument();
  expect(previewLimitText(key.endsWith('.png') ? 'image' : 'text')).toBe(text);
  expect(within(group).getByText(text)).toBeInTheDocument();
  expect(within(group).queryByRole('button', { name: 'Show Preview' })).toBeNull();
  expect(screen.getByRole('button', { name: 'Download' })).toBeInTheDocument();
});

test('a file with no preview has no Preview group', () => {
  pane(obj('app.tar'));
  expect(screen.queryByRole('heading', { name: 'Preview' })).toBeNull();
});

test('a failed load says why and offers Retry', async () => {
  downloadObject.mockRejectedValue(new ApiError('Access Denied', 403, 'AccessDenied'));
  pane(obj('notes.txt'));
  const user = userEvent.setup();
  await user.click(screen.getByRole('button', { name: 'Show Preview' }));
  expect(await screen.findByText(/permission|403/i)).toBeInTheDocument();
  expect(screen.getByRole('button', { name: 'Retry' })).toBeInTheDocument();
});

test('a load in flight stops when the pane closes (another object opens)', async () => {
  downloadObject.mockReturnValue(new Promise<Blob>(() => {}));
  const view = pane(obj('notes.txt'));
  await userEvent.setup().click(screen.getByRole('button', { name: 'Show Preview' }));
  await vi.waitFor(() => expect(downloadObject).toHaveBeenCalled());
  const signal = downloadObject.mock.calls[0][2]!;
  view.unmount();
  expect(signal.aborted).toBe(true);
});
