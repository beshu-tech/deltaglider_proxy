// Verify the Copies on the new interface: every state of the classic Verify tab, and the requests it sends.
import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { afterEach, beforeEach, describe, expect, test, vi } from 'vitest';
import type { ParityOutcome } from '../adminApi';
import { ToastProvider } from '../kit/Toast';
import { ReplicationView } from '../next/RulesPage';
import { VerifyPage } from '../next/VerifyPage';
import { json, mockFetch } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const RULE = 'copyHzToBackup';
const VERIFY = `/_/api/admin/jobs/replication:${RULE}/verify`;
const START = '/_/api/admin/jobs';
let http: ReturnType<typeof mockFetch>;

afterEach(() => vi.unstubAllGlobals());

const safe: ParityOutcome = {
  rule_name: RULE, source_bucket: 'releases', dest_bucket: 'db-archive', source_objects: 4000, dest_objects: 4000, matched: 4000,
  missing_on_dest: 0, orphan_on_dest: 0, checksum_mismatch: 0, unverifiable: 0, truncated: false, cap_hit: false, unresolved: 0, in_sync: true,
  scanned_at: Math.floor(Date.now() / 1000) - 120, conflict_policy: 'content-diff', replicate_deletes: true,
  actionable: { rerun_fixes: 0, rerun_conditional: 0, needs_manual: 0, copy_failing: 0 }, missing_samples: [], orphan_samples: [], mismatch_samples: [],
  verdict: 'safe', verdict_summary: 'All 4,000 objects are present and verified identical.',
};
const missing = (n: number): ParityOutcome => ({
  ...safe, in_sync: false, matched: 4000 - n, missing_on_dest: n, verdict: 'at_risk', verdict_summary: `${n} objects are missing on the destination.`,
  actionable: { rerun_fixes: n, rerun_conditional: 0, needs_manual: 0, copy_failing: 0 },
  missing_samples: Array.from({ length: n }, (_, i) => ({
    key: `app/v${i}.zip`, kind: 'missing_on_dest' as const, unverifiable: false, detail: 'not on the destination',
    remediation: { reason: 'missing_on_destination' as const, reason_detail: 'Missing on the destination.', rerun_helps: { verdict: 'yes' as const }, fix: { action: 'run_now' as const }, fix_detail: 'A run copies it.' },
  })),
});

function serve(status: unknown, ruleStatus = 'idle') {
  http.on('GET', START, json({ jobs: [{ id: `replication:${RULE}`, kind: 'replication', name: RULE, status: ruleStatus, last_run_at: 5 }] }));
  http.on('GET', VERIFY, json(status));
}
const page = () => renderWithQuery(<RouterProvider navigate={vi.fn()}><ToastProvider><VerifyPage rule={RULE} onSessionExpired={vi.fn()} /></ToastProvider></RouterProvider>);

beforeEach(() => {
  http = mockFetch();
});

describe('the states of an audit', () => {
  test('never run: it says what the audit does, and Run Audit starts a full audit', async () => {
    serve({ status: 'idle', progress_scanned: 0 });
    http.on('POST', START, json({ job_id: 7, id: 'maintenance:7' }, 202));
    page();
    expect(await screen.findByText(/It does not read the bytes of the destination/)).toBeInTheDocument();
    await userEvent.setup().click(screen.getByRole('button', { name: 'Run Audit' }));
    await waitFor(() => expect(http.callsTo('POST', START)).toHaveLength(1));
    expect(http.callsTo('POST', START)[0].body).toEqual({ kind: 'verify', params: { rule: RULE, scope: 'all' } });
  });

  test('a first audit shows its phase and the count in objects; Cancel stops its run', async () => {
    serve({ status: 'running', job_id: 9, phase: 'reading', progress_scanned: 10, progress_total: 40 });
    http.on('POST', '/_/api/admin/jobs/maintenance%3A9/cancel', json({ status: 'cancelling' }));
    page();
    expect(await screen.findByRole('heading', { level: 2, name: 'Reading object metadata…' })).toBeInTheDocument();
    expect(screen.getByText(/10 of 40 objects read/)).toBeInTheDocument();
    expect(screen.getByRole('progressbar', { name: 'Audit progress' })).toBeInTheDocument();
    await userEvent.setup().click(screen.getByRole('button', { name: 'Cancel Audit' }));
    await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/jobs/maintenance%3A9/cancel')).toHaveLength(1));
  });

  test('a re-audit keeps the previous verdict in view, not live', async () => {
    serve({ status: 'running', phase: 'listing_destination', progress_scanned: 1200, progress_total: 4000, previous_outcome: safe });
    page();
    expect(await screen.findByText(/1,200 of about 4,000 objects listed/)).toBeInTheDocument();
    expect(screen.getByText(/The result below is from 2m ago and is being refreshed/)).toBeInTheDocument();
    expect(screen.getByText('All 4,000 objects are present and verified identical')).toBeInTheDocument();
    expect(screen.queryByRole('button', { name: /Audit Again|Re-Audit/ })).toBeNull();
  });

  test('cancelled with no result, and failed with the server error', async () => {
    serve({ status: 'cancelled', progress_scanned: 0 });
    const { unmount } = page();
    expect(await screen.findByRole('heading', { level: 2, name: 'Verification Cancelled' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Run Verification' })).toBeEnabled();
    unmount();
    serve({ status: 'failed', progress_scanned: 0, error: 'list releases/ page failed: connection refused' });
    page();
    expect(await screen.findByText('list releases/ page failed: connection refused')).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Retry' })).toBeEnabled();
  });

  test('a cancelled or failed audit says so above the last complete result', async () => {
    serve({ status: 'failed', progress_scanned: 0, error: 'refused', outcome: safe });
    page();
    expect(await screen.findByText(/The last audit failed: refused\. The result below is from the last audit that finished/)).toBeInTheDocument();
    expect(screen.getByText('Verified in sync')).toBeInTheDocument();
  });

  test('a green result: the verdict, the rule context, how it was compared, and the limit of a metadata audit', async () => {
    serve({ status: 'completed', progress_scanned: 0, outcome: safe });
    page();
    expect(await screen.findByText('Verified in sync')).toBeInTheDocument();
    expect(screen.getByText(/Conflict policy: content diff · Mirror delete: on\. Checked 2m ago\. Compared recorded checksums and sizes, with no downloads/)).toBeInTheDocument();
    expect(screen.getByText(/does not read the bytes of the destination\. A byte-level check/)).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Re-Audit' })).toBeEnabled();
  });

  test('while a run of the rule copies, the audit buttons are off and say why', async () => {
    serve({ status: 'completed', progress_scanned: 0, outcome: safe }, 'running');
    page();
    const button = await screen.findByRole('button', { name: 'Re-Audit' });
    await waitFor(() => expect(button).toBeDisabled());
    expect(screen.getByRole('note')).toHaveTextContent(/run of this rule is in progress/);
    expect(button).toHaveAccessibleDescription(/run of this rule is in progress/);
  });

  test('a rule that does not exist says so, with the way back', async () => {
    http.on('GET', START, json({ jobs: [] }));
    http.on('GET', VERIFY, json({ status: 'idle', progress_scanned: 0 }));
    page();
    expect(await screen.findByText(/No replication rule is named “copyHzToBackup”/)).toBeInTheDocument();
    expect(screen.getByRole('link', { name: 'Show All Rules' })).toBeInTheDocument();
  });

  test('a failed read of the status is the page state, with Retry', async () => {
    http.on('GET', START, json({ jobs: [] }));
    http.on('GET', VERIFY, json({ error: 'boom' }, 500));
    page();
    expect(await screen.findByRole('heading', { name: 'The Verification Cannot Be Loaded' })).toBeInTheDocument();
    expect(screen.getByRole('button', { name: 'Retry' })).toBeInTheDocument();
  });
});

describe('what the result offers', () => {
  test('unread objects: the names, the errors, and a re-check that sends scope unresolved', async () => {
    const o: ParityOutcome = {
      ...safe, in_sync: false, truncated: true, unresolved: 3, verdict: 'incomplete', verdict_summary: 'Nothing is missing, but 3 objects could not be read.',
      unresolved_keys: ['k0.zip', 'k1.zip', 'k2.zip'].map((dest_key) => ({ dest_key, error: 'source: service error: 503 SlowDown' })),
    };
    serve({ status: 'completed', progress_scanned: 0, outcome: o });
    http.on('POST', START, json({ job_id: 8, id: 'maintenance:8' }, 202));
    page();
    expect(await screen.findByRole('heading', { level: 2, name: '3 Objects Could Not Be Read' })).toBeInTheDocument();
    expect(screen.getByText('source: service error: 503 SlowDown')).toBeInTheDocument();
    expect(screen.getByText('k0.zip, k1.zip, k2.zip')).toBeInTheDocument();
    expect(screen.queryByText(/Showing the first/)).toBeNull();
    await userEvent.setup().click(screen.getByRole('button', { name: 'Re-Check These 3 Objects' }));
    await waitFor(() => expect(http.callsTo('POST', START)).toHaveLength(1));
    expect(http.callsTo('POST', START)[0].body).toEqual({ kind: 'verify', params: { rule: RULE, scope: 'unresolved' } });
  });

  test('findings: each with its issue, why and fix; Run the Rule Now starts the run, then the audit follows when it ends', async () => {
    serve({ status: 'completed', progress_scanned: 0, outcome: missing(2) });
    http.on('POST', `/_/api/admin/jobs/replication%3A${RULE}/run-now`, json({ status: 'accepted' }, 202));
    http.on('POST', START, json({ job_id: 10, id: 'maintenance:10' }, 202));
    page();
    const group = (await screen.findByRole('heading', { level: 2, name: 'Differences' })).closest('section')!;
    expect(within(group).getByText('app/v0.zip')).toBeInTheDocument();
    expect(within(group).getAllByText('Missing on destination')).toHaveLength(2);
    expect(within(group).getAllByText(/Re-run fixes this · Missing on the destination/)).toHaveLength(2);
    expect(group).toHaveTextContent('A run of the rule fixes 2 of the 2 shown. After a fix, audit again to confirm');
    expect(screen.getByText(/Re-run will fix 2 \(in the sampled findings, not the exact totals\)$/)).toBeInTheDocument();
    await userEvent.setup().click(within(group).getByRole('button', { name: 'Run the Rule Now' }));
    await waitFor(() => expect(http.callsTo('POST', `/_/api/admin/jobs/replication%3A${RULE}/run-now`)).toHaveLength(1));
    expect(await screen.findByText('Run started: the audit starts again when the run ends')).toBeInTheDocument();
  });

  test('only size matched: an info group and no difference rows', async () => {
    serve({ status: 'completed', progress_scanned: 0, outcome: { ...safe, in_sync: false, unverifiable: 5, verdict: 'incomplete', verdict_summary: 'Not fully verified.' } });
    page();
    expect(await screen.findByRole('heading', { level: 2, name: '5 Objects Match on Size, Not on Checksum' })).toBeInTheDocument();
    expect(screen.queryByRole('heading', { level: 2, name: 'Differences' })).toBeNull();
  });
});

describe('the view in the Replication page', () => {
  test('?verify=<rule> shows the Verify page, with a path back to the rules', async () => {
    serve({ status: 'idle', progress_scanned: 0 });
    renderWithQuery(<RouterProvider navigate={vi.fn()}><ToastProvider><ReplicationView search={`?verify=${RULE}`} navigate={vi.fn()} onSessionExpired={vi.fn()} /></ToastProvider></RouterProvider>);
    const nav = await screen.findByRole('navigation', { name: 'Location' });
    expect(screen.getByRole('heading', { level: 1, name: 'Verify the Copies' })).toBeInTheDocument();
    expect(within(nav).getByRole('link', { name: 'Replication' })).toHaveAttribute('href', expect.stringContaining('storage/replication'));
  });
});
