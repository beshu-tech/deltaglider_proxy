// R23-2 follow-up: the text net leaves code views, YAML and raw values alone, and every Copy puts the raw value on the clipboard.
import { render, screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, beforeEach, expect, test, vi } from 'vitest';
import InspectorPanel from '../components/InspectorPanel';
import { installHiddenTextNet } from '../hiddenTextNet';
import DetailsPane from '../next/DetailsPane';
import { SectionYamlDialog } from '../next/SystemYamlDialogs';
import { mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';
import type { S3Object } from '../types';

const EVIL = 'a\u202Eb\u202C';
const MARKED = 'a⟨U+202E⟩b⟨U+202C⟩';
const KEY = `v1/rep${'\u202E'}ort.txt`;
const KEY_SHOWN = 'v1/rep⟨U+202E⟩ort.txt';
const URL_RAW = `https://proxy/releases/${KEY}?X-Amz-Signature=abc`;

const s3 = vi.hoisted(() => ({ presign: vi.fn(async (): Promise<string> => '') }));
vi.mock('../s3client', async (importOriginal) => ({
  ...(await importOriginal<typeof import('../s3client')>()),
  headObject: vi.fn(async () => ({ headers: {}, storageType: 'delta', storedSize: 5 })),
  getPresignedUrl: () => s3.presign(),
  getObjectUrl: () => 'http://proxy/releases/x',
}));

let stop: () => void;
let http: ReturnType<typeof mockFetch>;
beforeEach(() => {
  http = mockFetch();
  s3.presign.mockResolvedValue(URL_RAW);
  Object.defineProperty(window, 'isSecureContext', { value: true, configurable: true });
  stop = installHiddenTextNet(document.body);
});
afterEach(() => {
  stop();
  vi.unstubAllGlobals();
});
const copied = () => navigator.clipboard.readText();
const tick = () => new Promise((r) => setTimeout(r, 0));

test('a pre, a data-raw value and an editable YAML stay raw; a code element and a span are marked', async () => {
  render(
    <section>
      <pre>{`bucket: ${EVIL}`}</pre>
      <span data-raw="">{EVIL}</span>
      <textarea defaultValue={`name: ${EVIL}`} aria-label="yaml" />
      <code>{EVIL}</code>
      <span>{EVIL}</span>
    </section>,
  );
  await tick();
  expect(document.querySelector('pre')?.textContent).toBe(`bucket: ${EVIL}`);
  expect(document.querySelector('[data-raw]')?.textContent).toBe(EVIL);
  expect(screen.getByLabelText('yaml')).toHaveValue(`name: ${EVIL}`);
  expect(document.querySelector('code')?.textContent).toBe(MARKED);
  expect(document.querySelector('section > span:not([data-raw])')?.textContent).toBe(MARKED);
});

test('the YAML preview of a section shows a name with a hidden control raw, and Copy copies it raw', async () => {
  http.on('GET', '/_/api/admin/config/section/storage', () => new Response(`buckets:\n  ${EVIL}: {}\n`));
  const user = userEvent.setup();
  renderWithQuery(<SectionYamlDialog onClose={vi.fn()} onSessionExpired={vi.fn()} />);
  const view = await screen.findByRole('region', { name: 'storage section YAML' });
  await waitFor(() => expect(view.textContent).toContain(EVIL));
  await tick();
  expect(view.textContent).toBe(`buckets:\n  ${EVIL}: {}\n`);
  await user.click(screen.getByRole('button', { name: 'Copy' }));
  await waitFor(async () => expect(await copied()).toBe(`buckets:\n  ${EVIL}: {}\n`));
});

test('next Details: the path is shown with the mark, Copy Path copies the raw path', async () => {
  const o: S3Object = { key: KEY, size: 5, lastModified: '2026-12-01T10:00:00.000Z', etag: '', headers: {} };
  const user = userEvent.setup();
  render(<DetailsPane bucket="releases" object={o} mode="beside" onClose={vi.fn()} canRead canList={false} onShare={vi.fn()} deleteBlock={null} onDelete={vi.fn()} />);
  await tick();
  expect(document.body.textContent).toContain(KEY_SHOWN);
  expect(document.body.textContent).not.toContain('\u202E');
  await user.click(await screen.findByRole('button', { name: 'Copy Path' }));
  await waitFor(async () => expect(await copied()).toBe(KEY));
});

test('classic Share: the dialog shows no raw control, and Copy copies the raw link', async () => {
  const o = { key: KEY, size: 5, lastModified: '2026-01-01T00:00:00Z' } as S3Object;
  const user = userEvent.setup();
  renderWithQuery(<InspectorPanel canList={false} bucket="releases" object={o} onClose={() => {}} onDeleted={() => {}} hasAdminSession={false} />);
  await user.click(await screen.findByRole('button', { name: 'Share link' }));
  await user.click(await screen.findByRole('radio', { name: '7 days' }));
  await user.click(screen.getByRole('button', { name: 'Create link' }));
  await screen.findByText('Signed link ready');
  expect(screen.getByTestId('share-url').textContent).not.toContain('\u202E');
  await user.click(screen.getByRole('button', { name: /Copy link/ }));
  await waitFor(async () => expect(await copied()).toBe(URL_RAW));
});
