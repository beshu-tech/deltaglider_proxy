/**
 * The Storage card, the admin banner, the plain upload refusals and the
 * pre-check limit: the copy of each state is a contract (issue #204).
 */
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { afterEach, describe, expect, test, vi } from 'vitest';
import StorageCard from '../components/StorageCard';
import { darkColors } from '../ThemeContext';
import StorageBanner from '../components/StorageBanner';
import { useUploadLimits } from '../queries/uploadLimits';
import { queryClient } from '../queries/client';
import { qk } from '../queries/keys';
import { ApiError, normalizeS3Error, throwApiError } from '../errorHandling';
import { plainError } from '../plainError';
import { precheckUpload } from '../uploadPrecheck';
import { json, mockFetch } from '../test/fetchMock';
import { renderHookWithQuery, renderWithQuery } from '../test/render';

const GB = 1024 ** 3;
const hexToRgb = (hex: string) => {
  const n = parseInt(hex.slice(1), 16);
  return `rgb(${n >> 16}, ${(n >> 8) & 255}, ${n & 255})`;
};
const STATUS = '/_/api/admin/storage/status';
/** The card also asks which backends do not answer. */
const withBackends = () => mockFetch().on('GET', '/_/api/admin/backends', json({ default_backend: 'local', backends: [] }));
afterEach(() => {
  sessionStorage.clear();
  vi.unstubAllGlobals();
  queryClient.clear();
});

const NOTHING = { unfinished_uploads: { count: 0, bytes: 0 }, cached_bytes: 0 };
const disk = { path: '/var/lib/dgp', free_bytes: 41 * GB, total_bytes: 500 * GB };
const cases: [string, object, string[]][] = [
  ['healthy', { state: 'healthy', largest_file: 37 * GB, cleanup: NOTHING }, ['Disk space is healthy', 'You can upload files up to 37 GiB.', 'Change the limit']],
  ['checking', { state: 'checking', largest_file: 37 * GB, cleanup: NOTHING }, ['Checking the disk', 'You can upload files up to 37 GiB.']],
  [
    'filling_up',
    { state: 'filling_up', largest_file: 37 * GB, disk, measured_secs_ago: 3, cleanup: NOTHING },
    ['The disk is filling up', 'Uploads will pause when /var/lib/dgp is full. It has 41 GiB left.', 'Free up space on that disk.'],
  ],
  [
    'large_paused',
    { state: 'large_paused', largest_file: 37 * GB, disk, measured_secs_ago: 3, cleanup: NOTHING },
    ['Large uploads are paused', 'The disk /var/lib/dgp is full. Small files may still upload. Downloads still work.', 'Uploads resume by themselves when space is free.'],
  ],
  [
    'large_paused without a disk',
    { state: 'large_paused', largest_file: 37 * GB, disk: null, measured_secs_ago: null, cleanup: NOTHING },
    ['Large uploads are paused', 'The disk is full. Small files may still upload. Downloads still work.', 'Uploads resume by themselves when space is free.'],
  ],
  [
    'spool_unusable',
    { state: 'spool_unusable', largest_file: 37 * GB, path: '/var/lib/dgp/spool', cleanup: NOTHING },
    [
      'The spool directory cannot be written',
      'The proxy cannot write to /var/lib/dgp/spool. Large uploads fail. Small files may still upload. Downloads still work.',
      'Fix the permissions or the disk of that directory. The proxy checks again by itself.',
    ],
  ],
  [
    'backend_paused',
    {
      state: 'backend_paused',
      largest_file: 37 * GB,
      backends: [{ name: 'hetzner-fsn1', path: '/mnt/a', free_bytes: 0 }, { name: 'local-disk', path: '/mnt/b', free_bytes: 0 }],
      large_uploads_paused: true,
      measured_secs_ago: 3,
      cleanup: NOTHING,
    },
    [
      'Uploads are paused',
      'The disk /mnt/a is full. Uploads to its buckets are paused. Downloads still work.',
      'The disk /mnt/b is full. Uploads to its buckets are paused. Downloads still work.',
      'Uploads resume by themselves when space is free.',
    ],
  ],
];

describe('the Storage card', () => {
  test.each(cases)('%s shows exactly its copy', async (_name, body, copy) => {
    withBackends().on('GET', STATUS, json(body));
    renderWithQuery(<StorageCard />);
    await screen.findByText(copy[0]);
    const card = screen.getByTestId('storage-card');
    // Title, then every sentence, whole.
    for (const text of copy) expect(card).toHaveTextContent(text);
    const expected = copy.join('');
    expect((card.textContent ?? '').replace(/\s+/g, '')).toBe(expected.replace(/\s+/g, ''));
  });

  // #204 (3): the icon chip names the state with its colour, as the System page of the new interface does with its status text.
  test.each([
    ['healthy', 'ACCENT_GREEN'],
    ['checking', 'ACCENT_BLUE'],
    ['filling_up', 'ACCENT_AMBER'],
    ['large_paused', 'ACCENT_RED'],
  ] as const)('the icon of the %s card has the colour %s', async (state, tone) => {
    withBackends().on('GET', STATUS, json({ state, largest_file: 37 * GB, disk, measured_secs_ago: 3, cleanup: NOTHING }));
    renderWithQuery(<StorageCard />);
    const card = await screen.findByTestId('storage-card');
    const chip = card.querySelector('.anticon')?.parentElement as HTMLElement;
    expect(chip.style.color).toBe(hexToRgb(darkColors[tone]));
  });

  test('a backend that does not answer is named in the card, so "Disk space is healthy" is not the whole story (UX r8 #6)', async () => {
    mockFetch()
      .on('GET', STATUS, json({ state: 'healthy', largest_file: 37 * GB, cleanup: NOTHING }))
      .on('GET', '/_/api/admin/backends', json({ default_backend: 'minio', backends: [{ name: 'minio', backend_type: 's3', path: null, health: { status: 'unreachable', detail: 'x', probed_at: 1 }, encryption: { mode: 'none', has_key: false, shim_active: false } }] }));
    renderWithQuery(<StorageCard />);
    expect(await screen.findByText('Disk space is healthy')).toBeInTheDocument();
    expect(await screen.findByText('The backend “minio” does not answer.')).toBeInTheDocument();
  });

  test('the browser view renders no card', async () => {
    const http = withBackends().on('GET', STATUS, json({ largest_file: GB, uploads_paused: false }));
    const { container } = renderWithQuery(<StorageCard />);
    await waitFor(() => expect(http.callsTo('GET', STATUS)).toHaveLength(1));
    expect(container).toBeEmptyDOMElement();
  });

  test('"Change the limit" opens the one-field editor inside the card, and Close hides it', async () => {
    const SECTION = '/_/api/admin/config/section/advanced';
    withBackends()
      .on('GET', STATUS, json(cases[0][1]))
      .on('GET', SECTION, json({}))
      .on('GET', '/_/api/admin/config', json({}));
    const user = userEvent.setup();
    renderWithQuery(<StorageCard />);
    expect(screen.queryByRole('radiogroup', { name: 'Largest file' })).not.toBeInTheDocument();
    await user.click(await screen.findByRole('button', { name: 'Change the limit' }));
    const card = screen.getByTestId('storage-card');
    expect(await within(card).findByRole('radiogroup', { name: 'Largest file' })).toBeInTheDocument();
    await user.click(within(card).getByRole('button', { name: 'Close' }));
    expect(screen.queryByRole('radiogroup', { name: 'Largest file' })).not.toBeInTheDocument();
  });
});

describe('the cleanup buttons', () => {
  const UPLOADS = '/_/api/admin/storage/cleanup/uploads';
  const CACHE = '/_/api/admin/storage/cleanup/cache';
  const withCleanup = (state: object, cleanup: object) => ({ ...state, cleanup });
  const filling = cases.find(([n]) => n === 'filling_up')![1];
  const both = { unfinished_uploads: { count: 3, bytes: 3 * GB }, cached_bytes: 2 * GB };

  test.each(['filling_up', 'large_paused', 'backend_paused'])('%s shows both buttons with their counts', async (state) => {
    const body = cases.find(([n]) => n === state)![1];
    withBackends().on('GET', STATUS, json(withCleanup(body, both)));
    renderWithQuery(<StorageCard />);
    expect(await screen.findByRole('button', { name: 'Remove 3 unfinished uploads (3 GiB)' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Clear cached files (2 GiB)' })).toBeInTheDocument();
  });

  test('filling up asks to free space or clean up here, only while a button shows', async () => {
    withBackends().on('GET', STATUS, json(withCleanup(filling, both)));
    const { unmount } = renderWithQuery(<StorageCard />);
    expect(await screen.findByText('Free up space on that disk, or clean up here:')).toBeInTheDocument();
    unmount();
    queryClient.clear();
    withBackends().on('GET', STATUS, json(filling));
    renderWithQuery(<StorageCard />);
    expect(await screen.findByText('Free up space on that disk.')).toBeInTheDocument();
  });

  test('a button is hidden when its count is 0, and healthy shows none', async () => {
    withBackends().on('GET', STATUS, json(withCleanup(filling, { unfinished_uploads: { count: 1, bytes: GB }, cached_bytes: 0 })));
    const { unmount } = renderWithQuery(<StorageCard />);
    expect(await screen.findByRole('button', { name: 'Remove 1 unfinished upload (1 GiB)' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /^Clear cached files/ })).not.toBeInTheDocument();
    unmount();
    queryClient.clear();
    withBackends().on('GET', STATUS, json(withCleanup(cases[0][1], both)));
    renderWithQuery(<StorageCard />);
    await screen.findByText('Disk space is healthy');
    expect(screen.queryByRole('button', { name: /^(Remove|Clear)/ })).not.toBeInTheDocument();
  });

  test('a click posts with no body and no id, then reads the status again', async () => {
    const http = withBackends()
      .on('GET', STATUS, json(withCleanup(filling, both)))
      .on('POST', UPLOADS, json({ removed: 3, freed_bytes: 3 * GB }))
      .on('POST', CACHE, json({ removed: 0, freed_bytes: 2 * GB }));
    const user = userEvent.setup();
    renderWithQuery(<StorageCard />);
    await user.click(await screen.findByRole('button', { name: /^Remove 3 unfinished uploads/ }));
    await waitFor(() => expect(http.callsTo('POST', UPLOADS)).toHaveLength(1));
    expect(http.callsTo('POST', UPLOADS)[0].body).toBeUndefined();
    expect(await screen.findByText('Removed 3 uploads. 3 GiB is free.')).toBeInTheDocument();
    await waitFor(() => expect(http.callsTo('GET', STATUS).length).toBeGreaterThan(1));
    await user.click(screen.getByRole('button', { name: /^Clear cached files/ }));
    expect(await screen.findByText('Cleared 2 GiB of cached files.')).toBeInTheDocument();
  });

  test('nothing to remove says so', async () => {
    withBackends()
      .on('GET', STATUS, json(withCleanup(filling, both)))
      .on('POST', UPLOADS, json({ removed: 0, freed_bytes: 0 }));
    const user = userEvent.setup();
    renderWithQuery(<StorageCard />);
    await user.click(await screen.findByRole('button', { name: /^Remove 3 unfinished uploads/ }));
    expect(await screen.findByText('Nothing to remove.')).toBeInTheDocument();
  });
});

describe('the admin banner', () => {
  test.each([
    ['filling_up', 'The disk is filling up. Uploads will pause when it is full.'],
    ['large_paused', 'Large uploads are paused: the disk is full.'],
    ['backend_paused', 'Uploads are paused: the disk is full.'],
    ['spool_unusable', 'Large uploads fail: the proxy cannot write to its spool directory.'],
  ])('%s says its line and links to the fix', async (state, text) => {
    const body = cases.find(([n]) => n === state)![1];
    withBackends().on('GET', STATUS, json(body));
    const onFix = vi.fn();
    renderWithQuery(<StorageBanner enabled onFix={onFix} />);
    expect(await screen.findByText(text)).toBeInTheDocument();
    await userEvent.setup().click(screen.getByRole('button', { name: /^Open Storage/ }));
    expect(onFix).toHaveBeenCalled();
  });

  test('a filling disk can be dismissed, a pause cannot (R3-31)', async () => {
    const filling = cases.find(([n]) => n === 'filling_up')![1];
    withBackends().on('GET', STATUS, json(filling));
    const user = userEvent.setup();
    const { container } = renderWithQuery(<StorageBanner enabled onFix={() => {}} />);
    await user.click(await screen.findByRole('button', { name: 'Dismiss' }));
    expect(container).toBeEmptyDOMElement();
    queryClient.clear();
    withBackends().on('GET', STATUS, json(cases.find(([n]) => n === 'backend_paused')![1]));
    renderWithQuery(<StorageBanner enabled onFix={() => {}} />);
    await screen.findByText('Uploads are paused: the disk is full.');
    expect(screen.queryByRole('button', { name: 'Dismiss' })).toBeNull();
  });

  test.each(['healthy', 'checking'])('is absent for %s', async (state) => {
    const http = withBackends().on('GET', STATUS, json(cases.find(([n]) => n === state)![1]));
    const { container } = renderWithQuery(<StorageBanner enabled onFix={() => {}} />);
    await waitFor(() => expect(http.callsTo('GET', STATUS)).toHaveLength(1));
    expect(container).toBeEmptyDOMElement();
  });

  test('is absent for the browser view, even when paused', async () => {
    const http = withBackends().on('GET', STATUS, json({ largest_file: GB, uploads_paused: true }));
    const { container } = renderWithQuery(<StorageBanner enabled onFix={() => {}} />);
    await waitFor(() => expect(http.callsTo('GET', STATUS)).toHaveLength(1));
    expect(container).toBeEmptyDOMElement();
  });

  test('asks nothing of a session that is not an admin', () => {
    const http = withBackends();
    const { container } = renderWithQuery(<StorageBanner enabled={false} onFix={() => {}} />);
    expect(container).toBeEmptyDOMElement();
    expect(http.calls).toHaveLength(0);
  });
});

describe('plain upload refusals', () => {
  const PAUSED = "Uploads are paused. The server's disk is full. Try again later.";

  test('the S3 reason header of an AWS SDK error', () => {
    const sdk = Object.assign(new Error('Service Unavailable'), {
      name: 'ServiceUnavailable',
      $metadata: { httpStatusCode: 503 },
      $response: { headers: { 'x-deltaglider-reason': 'uploads-paused' } },
    });
    expect(plainError(normalizeS3Error(sdk, 'Upload object a'), 'x').text).toBe(PAUSED);
    expect(plainError(sdk, 'x').text).toBe(PAUSED);
  });

  test('the admin JSON reason', async () => {
    const res = json({ error: 'service_unavailable', message: 'x', reason: 'uploads-paused' }, 503);
    const err = await throwApiError(res, 'Copy').catch((e: unknown) => e);
    expect(err).toBeInstanceOf(ApiError);
    expect(plainError(err, 'x').text).toBe(PAUSED);
  });

  test('a plain 503 SlowDown has no paused sentence', () => {
    const sdk = Object.assign(new Error('slow'), { name: 'SlowDown', $metadata: { httpStatusCode: 503 } });
    expect(plainError(sdk, 'x').text).not.toBe(PAUSED);
  });

  test('EntityTooLarge names the limit the status poll read', () => {
    queryClient.setQueryData(qk.storageStatus(), { largest_file: 37 * GB, uploads_paused: false });
    const sdk = Object.assign(new Error('too big'), { name: 'EntityTooLarge', $metadata: { httpStatusCode: 413 } });
    expect(plainError(sdk, 'x').text).toBe('This file is too large. The limit is 37 GiB.');
  });
});

describe('the upload pre-check limit', () => {
  test('a non-admin session reads largest_file and ignores uploads_paused', async () => {
    withBackends().on('GET', STATUS, json({ largest_file: 10 * GB, uploads_paused: true }));
    const { result } = renderHookWithQuery(() => useUploadLimits('releases', false));
    await waitFor(() => expect(result.current.maxObjectSize).toBe(10 * GB));
    const r = precheckUpload([{ name: 'a', size: 1 }], result.current);
    expect(r.accepted).toHaveLength(1);
    expect(r.refused).toHaveLength(0);
  });
});
