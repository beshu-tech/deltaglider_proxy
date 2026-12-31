// Heal Metadata and Re-Encrypt of several buckets on the new interface: the classic requests, the same refusals, no blind press.
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import { ToastProvider } from '../kit/Toast';
import { HealMetadataDialog, ReencryptBucketsDialog, ReencryptProposalDialog } from '../next/JobStartDialogs';
import { bucketKeyEff, eff } from '../test/encryption';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const START = '/_/api/admin/jobs';
let http: ReturnType<typeof mockFetch>;
const onClose = vi.fn();
const expired = vi.fn();

const mount = (ui: React.ReactElement) => renderWithQuery(<RouterProvider navigate={vi.fn()}><ToastProvider>{ui}</ToastProvider></RouterProvider>);

beforeEach(() => {
  onClose.mockReset();
  expired.mockReset();
  http = mockFetch();
  http.on('GET', START, json({ jobs: [] }));
  http.on('GET', '/_/api/admin/buckets', json({
    buckets: [
      { name: 'releases', backend_name: 'hetzner-fsn1', effective_encryption: bucketKeyEff() },
      { name: 'db-archive', backend_name: 'aws-dr', effective_encryption: eff({ mode: 'none', encrypts: false, reencrypt: true, backend: 'aws-dr', legacy_key_id: 'old-key' }) },
      { name: 'downloads', backend_name: 'local-disk', effective_encryption: eff({ reencrypt: false }) },
    ],
  }));
});
afterEach(() => vi.unstubAllGlobals());

const heal = () => mount(<HealMetadataDialog onClose={onClose} onSessionExpired={expired} />);
const reencrypt = () => mount(<ReencryptBucketsDialog onClose={onClose} onSessionExpired={expired} />);
const box = (name: string) => screen.findByRole('checkbox', { name: new RegExp(`^${name}`) });

describe('Heal Metadata', () => {
  test('nothing is selected at first, so the action is off and counts nothing', async () => {
    heal();
    await box('releases');
    expect(screen.getByRole('button', { name: 'Heal Metadata' })).toBeDisabled();
    expect(screen.getByText('on hetzner-fsn1')).toBeInTheDocument();
  });

  test('the search narrows by bucket or backend and keeps a hidden selection', async () => {
    const user = userEvent.setup();
    heal();
    await user.click(await box('releases'));
    await user.type(screen.getByRole('textbox', { name: 'Search Buckets' }), 'local');
    expect(screen.queryByRole('checkbox', { name: /^releases/ })).toBeNull();
    expect(screen.getByRole('checkbox', { name: /^downloads/ })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Heal Metadata (1 Bucket)' })).toBeEnabled();
    await user.clear(screen.getByRole('textbox', { name: 'Search Buckets' }));
    await user.type(screen.getByRole('textbox', { name: 'Search Buckets' }), 'zzz');
    expect(screen.getByText('No bucket matches the search')).toBeInTheDocument();
  });

  test('Enter in the search never starts the job', async () => {
    const user = userEvent.setup();
    heal();
    await user.click(await box('releases'));
    await user.type(screen.getByRole('textbox', { name: 'Search Buckets' }), 're{Enter}');
    expect(http.callsTo('POST', START)).toHaveLength(0);
  });

  test('it sends the classic request and closes when every bucket started', async () => {
    http.on('POST', START, json({ started: [{ bucket: 'releases', job_id: 3 }], errors: [] }, 202));
    const user = userEvent.setup();
    heal();
    await user.click(await box('releases'));
    await user.click(screen.getByRole('checkbox', { name: /Show Healed Objects as Modified Now/ }));
    await user.click(screen.getByRole('button', { name: 'Heal Metadata (1 Bucket)' }));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(http.callsTo('POST', START)[0].body).toEqual({ kind: 'backfill-metadata', params: { buckets: ['releases'], refresh_last_modified: true } });
  });

  test('after a partial start only the failed bucket stays selected, and a second press sends only it', async () => {
    http.on('POST', START, json({ started: [{ bucket: 'releases', job_id: 3 }], errors: [{ bucket: 'downloads', error: 'a job already runs on this bucket' }] }, 202));
    const user = userEvent.setup();
    heal();
    await user.click(await box('releases'));
    await user.click(await box('downloads'));
    await user.click(screen.getByRole('button', { name: 'Heal Metadata (2 Buckets)' }));
    expect(await screen.findByRole('alert')).toHaveTextContent('downloads: a job already runs on this bucket');
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByRole('checkbox', { name: /^releases/ })).not.toBeChecked();
    expect(screen.getByRole('checkbox', { name: /^downloads/ })).toBeChecked();
    await user.click(screen.getByRole('button', { name: 'Heal Metadata (1 Bucket)' }));
    await waitFor(() => expect(http.callsTo('POST', START)).toHaveLength(2));
    expect(http.callsTo('POST', START)[1].body).toMatchObject({ params: { buckets: ['downloads'], refresh_last_modified: false } });
  });

  test('a failed request says so and keeps the selection', async () => {
    http.on('POST', START, json({ error: 'boom' }, 500));
    const user = userEvent.setup();
    heal();
    await user.click(await box('releases'));
    await user.click(screen.getByRole('button', { name: 'Heal Metadata (1 Bucket)' }));
    expect(await screen.findByRole('alert')).toBeInTheDocument();
    expect(screen.getByRole('checkbox', { name: /^releases/ })).toBeChecked();
  });

  test('the 503 warning is in the dialog before the press', async () => {
    heal();
    await box('releases');
    expect(screen.getByText(/Uploads and deletes get a temporary 503/)).toBeInTheDocument();
  });
});

describe('Re-Encrypt Buckets', () => {
  test('it lists only buckets the job can change, with their encryption, and counts the others', async () => {
    reencrypt();
    await box('releases');
    expect(screen.getByRole('checkbox', { name: /^db-archive/ })).toBeInTheDocument();
    expect(screen.queryByRole('checkbox', { name: /^downloads/ })).toBeNull();
    expect(screen.getByText(/on aws-dr · .*legacy key old-key/)).toBeInTheDocument();
    expect(screen.getByText(/1 bucket is not listed: the job has nothing to change there/)).toBeInTheDocument();
  });

  test('R59-5: the count line and the not-listed note both show', async () => {
    const user = userEvent.setup();
    reencrypt();
    expect(await screen.findByText(/^Nothing is selected until you choose it\. 1 bucket is not listed/)).toBeInTheDocument();
    await user.click(await box('releases'));
    expect(screen.getByText(/^1 of 2 selected\. 1 bucket is not listed/)).toBeInTheDocument();
  });

  test('it sends the classic request for the checked buckets', async () => {
    http.on('POST', START, json({ started: [{ bucket: 'releases', job_id: 4 }, { bucket: 'db-archive', job_id: 5 }], errors: [] }, 202));
    const user = userEvent.setup();
    reencrypt();
    await user.click(await box('releases'));
    await user.click(await box('db-archive'));
    await user.click(screen.getByRole('button', { name: 'Re-Encrypt (2 Buckets)' }));
    await waitFor(() => expect(onClose).toHaveBeenCalled());
    expect(http.callsTo('POST', START)[0].body).toEqual({ kind: 'reencrypt', params: { buckets: ['releases', 'db-archive'] } });
  });

  test('a refusal for missing atomic writes stays in the dialog, with its doc link, and its bucket stays selected', async () => {
    const text = 'bucket releases: no atomic writes. See https://example.test/docs/backend-capability-validation for the fix';
    http.on('POST', START, json({
      started: [{ bucket: 'db-archive', job_id: 5 }],
      errors: [{ bucket: 'releases', error: text, atomic_writes: { backend: 'hetzner-fsn1', verdict: 'non_cas' } }],
    }, 409));
    const user = userEvent.setup();
    reencrypt();
    await user.click(await box('releases'));
    await user.click(await box('db-archive'));
    await user.click(screen.getByRole('button', { name: 'Re-Encrypt (2 Buckets)' }));
    const alert = await screen.findByRole('alert');
    expect(within(alert).getByRole('link', { name: /backend-capability-validation/ })).toHaveAttribute('href', expect.stringContaining('backend-capability-validation'));
    expect(onClose).not.toHaveBeenCalled();
    expect(screen.getByRole('checkbox', { name: /^releases/ })).toBeChecked();
    expect(screen.getByRole('checkbox', { name: /^db-archive/ })).not.toBeChecked();
  });

  test('an expired session goes to the sign-in, not to an error', async () => {
    http.on('POST', START, json({ error: 'no session' }, 401));
    const user = userEvent.setup();
    reencrypt();
    await user.click(await box('releases'));
    await user.click(screen.getByRole('button', { name: 'Re-Encrypt (1 Bucket)' }));
    await waitFor(() => expect(expired).toHaveBeenCalled());
  });
});

describe('Re-encrypt proposal (R58-2)', () => {
  test('every bucket starts selected, and the caption says so, not "nothing"', async () => {
    const user = userEvent.setup();
    mount(<ReencryptProposalDialog buckets={['releases', 'downloads']} transition="encrypt" onClose={onClose} onSessionExpired={expired} />);
    expect(await screen.findByText('2 of 2 selected')).toBeInTheDocument();
    expect(screen.queryByText(/Nothing is selected/)).toBeNull();
    await user.click(await box('releases'));
    expect(screen.getByText('1 of 2 selected')).toBeInTheDocument();
    await user.click(await box('downloads'));
    expect(screen.getByText('Nothing is selected until you choose it')).toBeInTheDocument();
  });
});
