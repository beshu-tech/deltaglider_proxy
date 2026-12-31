// The status rows of the encryption flows: a conversion with Resume, and the legacy key with its usage check.
import { screen, waitFor } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, describe, expect, test, vi } from 'vitest';
import type { ConversionView, LegacyKeyUsage } from '../adminApi';
import { ToastProvider } from '../kit/Toast';
import { ConversionRow, LegacyKeyGroup } from '../next/EncryptionRows';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const START = '/_/api/admin/jobs';
let http: ReturnType<typeof mockFetch>;
const expired = vi.fn();
const mount = (ui: React.ReactElement) => renderWithQuery(<RouterProvider navigate={vi.fn()}><ToastProvider>{ui}</ToastProvider></RouterProvider>);

const view = (over: Partial<ConversionView> = {}): ConversionView => ({ open: true, run: 'ab12', adopted_after_cutoff: 0, job_on_this_node: null, ...over });

beforeEach(() => {
  expired.mockReset();
  http = mockFetch();
  http.on('GET', '/_/api/admin/backends/origins', json({ buckets: [] }));
  http.on('GET', '/_/api/admin/backends', json({ default_backend: 'hetzner-fsn1', backends: [] }));
});

describe('ConversionRow', () => {
  const row = (v: ConversionView, backend = 'hetzner-fsn1', cap: Parameters<typeof ConversionRow>[0]['capability'] = { verdict: 'cas-verified', via: 'probe' }) =>
    mount(<ConversionRow bucket="releases" view={v} backend={backend} capability={cap} onSessionExpired={expired} />);

  test('a run that is going shows its state and View Run, and offers no Resume', () => {
    row(view({ job_on_this_node: { id: 7, status: 'running', percent: 40 } }));
    expect(screen.getByRole('link', { name: 'View Run' })).toHaveAttribute('href', expect.stringContaining('maintenance'));
    expect(screen.queryByRole('button', { name: /Resume/ })).toBeNull();
  });

  test('a window that stopped offers Resume, and Resume re-opens the window', async () => {
    http.on('POST', START, json({ started: [{ bucket: 'releases', job_id: 9 }], errors: [] }, 202));
    const user = userEvent.setup();
    row(view({ open: false }));
    await user.click(screen.getByRole('button', { name: 'Resume the conversion of releases' }));
    await waitFor(() => expect(http.callsTo('POST', START)).toHaveLength(1));
    expect(http.callsTo('POST', START)[0].body).toEqual({ kind: 'reencrypt', params: { buckets: ['releases'], open_window: true } });
  });

  test('a versioned bucket asks about the old versions first, and the answer is sent', async () => {
    http.on('POST', START, json({ started: [{ bucket: 'releases', job_id: 9 }], errors: [] }, 202));
    const user = userEvent.setup();
    row(view({ open: false, versioned: true }));
    await user.click(screen.getByRole('button', { name: 'Resume the conversion of releases' }));
    expect(http.callsTo('POST', START)).toHaveLength(0);
    await user.click(await screen.findByRole('checkbox', { name: /Also delete the old unencrypted versions/ }));
    await user.click(screen.getByRole('button', { name: 'Resume' }));
    await waitFor(() => expect(http.callsTo('POST', START)).toHaveLength(1));
    expect(http.callsTo('POST', START)[0].body).toEqual({ kind: 'reencrypt', params: { buckets: ['releases'], purge_plaintext_versions: true, open_window: true } });
  });

  test('the delete-old-versions box is unticked on every open, also after a Resume', async () => {
    http.on('POST', START, json({ started: [{ bucket: 'releases', job_id: 9 }], errors: [] }, 202));
    const user = userEvent.setup();
    row(view({ open: false, versioned: true }));
    const resume = () => screen.getByRole('button', { name: 'Resume the conversion of releases' });
    await user.click(resume());
    await user.click(await screen.findByRole('checkbox', { name: /Also delete the old unencrypted versions/ }));
    await user.click(screen.getByRole('button', { name: 'Resume' }));
    await waitFor(() => expect(http.callsTo('POST', START)).toHaveLength(1));
    await waitFor(() => expect(screen.queryByRole('checkbox')).toBeNull());
    await user.click(resume());
    expect(await screen.findByRole('checkbox', { name: /Also delete the old unencrypted versions/ })).not.toBeChecked();
  });

  test('a refusal of the job stays on the row', async () => {
    http.on('POST', START, json({ started: [], errors: [{ bucket: 'releases', error: 'releases is under maintenance' }] }, 409));
    const user = userEvent.setup();
    row(view({ open: false }));
    await user.click(screen.getByRole('button', { name: 'Resume the conversion of releases' }));
    expect(await screen.findByText('releases is under maintenance')).toBeInTheDocument();
  });

  test('without atomic writes Resume is off, with the reason', () => {
    row(view({ open: false }), 'hetzner-fsn1', { verdict: 'non-cas' });
    expect(screen.getByRole('button', { name: 'Resume the conversion of releases' })).toBeDisabled();
    expect(screen.getByText(/Resume needs atomic writes, which hetzner-fsn1 does not support/)).toBeInTheDocument();
  });

  test('R59-4: the status sentence is set in the body font, not the code face', () => {
    row(view({ job_on_this_node: { id: 7, status: 'cancelled', percent: null } }));
    const sentence = screen.getByText(/re-encrypt job was cancelled/i);
    expect(sentence.closest('.kit-mono')).toBeNull();
  });

  test('objects stored after the start are said to be encrypted too', () => {
    row(view({ open: false, adopted_after_cutoff: 3 }));
    expect(screen.getByText(/3 objects were stored after encryption started/)).toBeInTheDocument();
  });
});

describe('LegacyKeyGroup', () => {
  const usage = (over: Partial<LegacyKeyUsage> = {}): LegacyKeyUsage =>
    ({ legacy_key_id: 'old', complete: true, limit: 50000, buckets: ['releases'], objects_scanned: 5, references_scanned: 1, objects_under_legacy_key: 0, references_under_legacy_key: 0, errors: [], examples: [], safe_to_clear: true, ...over }) as LegacyKeyUsage;
  const USAGE = '/_/api/admin/backends/hetzner-fsn1/legacy-key-usage';
  const group = (clear = vi.fn(async () => null as string | null), readOnly = false, legacyKeyId = 'old') =>
    ({ clear, ...mount(<LegacyKeyGroup owner="backend hetzner-fsn1" backend="hetzner-fsn1" legacyKeyId={legacyKeyId} readOnly={readOnly} clear={clear} />) });

  test('Clear stays off until a check proves that no object needs the key', async () => {
    http.on('GET', USAGE, json(usage({ objects_under_legacy_key: 2, safe_to_clear: false })));
    const user = userEvent.setup();
    group();
    expect(screen.getByRole('button', { name: /Clear Legacy Key/ })).toBeDisabled();
    // R58-5: the disabled button names the press that turns it on.
    expect(screen.getByRole('button', { name: /Clear Legacy Key/ })).toHaveAccessibleDescription(/Clear Legacy Key is off until you press Check Usage/);
    await user.click(screen.getByRole('button', { name: 'Check Usage' }));
    expect(await screen.findByText(/2 objects and 0 delta references still use the legacy key id old/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: /Clear Legacy Key/ })).toBeDisabled();
    expect(screen.getByRole('button', { name: /Clear Legacy Key/ })).not.toHaveAccessibleDescription(/is off until you press/);
  });

  test('after a clean check Clear asks, then runs the write', async () => {
    http.on('GET', USAGE, json(usage()));
    const user = userEvent.setup();
    const { clear } = group();
    await user.click(screen.getByRole('button', { name: 'Check Usage' }));
    await screen.findByText(/No object uses the legacy key id old/);
    await user.click(screen.getByRole('button', { name: /Clear Legacy Key/ }));
    expect(await screen.findByText(/cannot be read any more after this/)).toBeInTheDocument();
    await user.click(screen.getByRole('button', { name: 'Clear Legacy Key' }));
    await waitFor(() => expect(clear).toHaveBeenCalledTimes(1));
  });

  test('a check of another key id does not enable Clear', async () => {
    http.on('GET', USAGE, json(usage({ legacy_key_id: 'older' })));
    const user = userEvent.setup();
    group();
    await user.click(screen.getByRole('button', { name: 'Check Usage' }));
    await waitFor(() => expect(screen.getByRole('button', { name: 'Check Again' })).toBeInTheDocument());
    expect(screen.getByRole('button', { name: /Clear Legacy Key/ })).toBeDisabled();
  });

  test('a refused clear keeps the dialog open with the reason', async () => {
    http.on('GET', USAGE, json(usage()));
    const user = userEvent.setup();
    group(vi.fn(async () => 'This section changed in another tab'));
    await user.click(screen.getByRole('button', { name: 'Check Usage' }));
    await screen.findByText(/No object uses/);
    await user.click(screen.getByRole('button', { name: /Clear Legacy Key/ }));
    await user.click(await screen.findByRole('button', { name: 'Clear Legacy Key' }));
    expect(await screen.findByText('This section changed in another tab')).toBeInTheDocument();
  });

  test('an env-supplied key shows the check but no Clear', () => {
    group(undefined, true);
    expect(screen.getByRole('button', { name: 'Check Usage' })).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Clear Legacy Key/ })).toBeNull();
  });
});
