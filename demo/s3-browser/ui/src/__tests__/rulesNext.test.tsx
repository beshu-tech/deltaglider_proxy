import { screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import type { JobRunEntry, LifecycleRuleConfig, ReplicationRuleConfig } from '../adminApi';
import type { JobRow } from '../jobsView';
import { ToastProvider } from '../kit/Toast';
import { LifecycleView, ReplicationView } from '../next/RulesPage';
import { json, mockFetch, type RecordedRequest } from '../test/fetchMock';
import { renderWithQuery } from '../test/render';

const SECTION = '/_/api/admin/config/section/storage';
const R1 = { name: 'r1', enabled: true, source: { bucket: 'src', prefix: '' }, destination: { bucket: 'dst', prefix: '' }, interval: '24h', batch_size: 100, replicate_deletes: false, conflict: 'newer-wins', include_globs: [], exclude_globs: [], strict_content_diff: true } as ReplicationRuleConfig;
const L1: LifecycleRuleConfig = { name: 'l1', enabled: true, bucket: 'logs', prefix: '', action: 'delete', expire_after: '30d', include_globs: [], exclude_globs: [], batch_size: 100 };

let http: ReturnType<typeof mockFetch>;
let stored: { body: Record<string, unknown>; version: number };
const sectionGet = () => new Response(JSON.stringify(stored.body), { status: 200, headers: { 'content-type': 'application/json', etag: `"v${stored.version}"` } });
/** RFC 7396, as the server merges a section PUT (section_level.rs:455-489): objects merge, arrays and scalars replace, null removes. */
const mergePatch = (target: unknown, patch: unknown): unknown => {
  if (patch === null || typeof patch !== 'object' || Array.isArray(patch)) return patch;
  const out: Record<string, unknown> = target !== null && typeof target === 'object' && !Array.isArray(target) ? { ...(target as Record<string, unknown>) } : {};
  for (const [k, v] of Object.entries(patch)) {
    if (v === null) delete out[k];
    else out[k] = mergePatch(out[k], v);
  }
  return out;
};
const sectionPut = (req: RecordedRequest) => {
  if (req.headers['if-match'] !== `"v${stored.version}"`) return json({ error: 'storage section changed' }, 409);
  stored = { body: mergePatch(stored.body, req.body) as Record<string, unknown>, version: stored.version + 1 };
  return new Response(JSON.stringify({ ok: true, warnings: [], requires_restart: false }), { status: 200, headers: { 'content-type': 'application/json', etag: `"v${stored.version}"` } });
};
const row = (kind: 'replication' | 'lifecycle', name: string, over: Partial<JobRow> = {}): JobRow => ({
  id: `${kind}:${name}`,
  kind,
  name,
  scope: { bucket: 'src' },
  trigger: 'scheduled',
  enabled: true,
  paused: false,
  status: 'completed',
  progress: { processed: 0, bytes: 0, failed: 0, skipped: 0 },
  last_run_at: null,
  next_due_at: null,
  detail: {},
  ...over,
});
const run = (id: number, status: JobRunEntry['status'], more: Partial<JobRunEntry> = {}): JobRunEntry => ({ id, triggered_by: 'run-now', started_at: 1, status, objects_scanned: 0, objects_processed: 0, objects_skipped: 0, bytes: 0, errors: 0, ...more });
let runs: JobRunEntry[];

beforeEach(() => {
  stored = { body: { replication: { enabled: true, tick_interval: '30s', rules: [R1] }, lifecycle: { enabled: false, tick_interval: '1h', rules: [L1] } }, version: 1 };
  runs = [run(7, 'completed', { triggered_by: 'scheduler' })];
  http = mockFetch();
  http.on('GET', SECTION, () => sectionGet());
  http.on('PUT', SECTION, (req) => sectionPut(req));
  http.on('GET', '/_/api/admin/jobs', () => json({ workers: {}, jobs: [row('replication', 'r1'), row('lifecycle', 'l1')] }));
  http.on('GET', '/_/api/admin/buckets', json({ buckets: [] }));
  http.on('GET', /\/_\/api\/admin\/jobs\/[^/]+\/runs/, () => json({ runs }));
  // One rule row, as Run Now and a rename read it again.
  http.on('GET', /^\/_\/api\/admin\/jobs\/(replication|lifecycle)%3A[^/?]+$/, (req) => {
    const [kind, name] = decodeURIComponent(req.path.split('/').pop() ?? '').split(':');
    return json(row(kind as 'replication' | 'lifecycle', name));
  });
});

const view = (kind: 'replication' | 'lifecycle') =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>{kind === 'replication' ? <ReplicationView onSessionExpired={vi.fn()} /> : <LifecycleView onSessionExpired={vi.fn()} />}</ToastProvider>
    </RouterProvider>,
  );
const openMenu = async (name: string) => {
  await userEvent.setup().click(await screen.findByRole('button', { name: `${name} Menu` }));
  return screen.findByRole('menu');
};
const puts = () => http.callsTo('PUT', SECTION);

test('an edit sends one PUT of the rule list only, with If-Match, and keeps the fields the form does not show', async () => {
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  const interval = within(dialog).getByRole('textbox', { name: 'Interval' });
  await user.clear(interval);
  await user.type(interval, '1h');
  // Copy only, newer-wins: nothing to warn about.
  expect(within(dialog).queryByText(/not known/)).toBeNull();
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  expect(puts()[0].headers['if-match']).toBe('"v1"');
  expect(puts()[0].body).toEqual({ replication: { rules: [{ ...R1, interval: '1h' }] } });
});

test('turning deletes on says who loses objects, that the count is not known, and the save is red', async () => {
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('switch', { name: 'Delete on Destination' }));
  expect(within(dialog).getByText(/also objects that other tools wrote there.*not known: the proxy has no dry run.*cannot be restored/)).toBeInTheDocument();
  expect(within(dialog).getByRole('button', { name: 'Save Rule' })).toHaveClass('kit-btn--destructive');
});

test('Delete Rule reads the section again, then uses the delete route: no PUT', async () => {
  http.on('POST', '/_/api/admin/jobs/replication%3Ar1/delete', json({ ok: true }));
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Delete Rule…' }));
  const dialog = await screen.findByRole('alertdialog');
  expect(dialog).toHaveTextContent('The copies on the destination stay');
  const reads = http.callsTo('GET', SECTION).length;
  await user.click(within(dialog).getByRole('button', { name: 'Delete Rule' }));
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/jobs/replication%3Ar1/delete')).toHaveLength(1));
  expect(http.callsTo('GET', SECTION).length).toBeGreaterThan(reads);
  expect(puts()).toHaveLength(0);
});

test('Delete Rule of a rule that changed elsewhere sends no delete', async () => {
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Delete Rule…' }));
  stored = { body: { replication: { enabled: true, rules: [{ ...R1, interval: '2h' }] } }, version: 2 };
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Delete Rule' }));
  expect(await screen.findByText(/The rule changed in another tab/)).toBeInTheDocument();
  expect(http.calls.filter((c) => c.method === 'POST' && c.path.endsWith('/delete'))).toHaveLength(0);
});

test('Run Now: started, then the counts of the run the server shows; never before', async () => {
  http.on('POST', '/_/api/admin/jobs/replication%3Ar1/run-now', json({ run_id: 0 }, 202));
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Run Now' }));
  expect(await screen.findByText('The proxy started the run')).toBeInTheDocument();
  runs = [run(8, 'completed', { objects_processed: 3 }), ...runs];
  expect(await screen.findByText('Finished: 3 copied', {}, { timeout: 5000 })).toBeInTheDocument();
});

test('Run Now refused: the reason; no answer: the outcome is not known, and Check Again reads the runs', async () => {
  http.on('POST', '/_/api/admin/jobs/replication%3Ar1/run-now', json({ error: 'rule is already running' }, 409));
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Run Now' }));
  expect(await screen.findByText(/The run did not start\. .*already running/i)).toBeInTheDocument();

  http.on('POST', '/_/api/admin/jobs/replication%3Ar1/run-now', () => Promise.reject(new TypeError('Failed to fetch')));
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Run Now' }));
  expect(await screen.findByText(/not known whether the run started/)).toBeInTheDocument();
  runs = [run(8, 'running'), ...runs];
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Check Again' }));
  expect(await screen.findByText('Running', { selector: '[role=status] *' })).toBeInTheDocument();
});

test('turning lifecycle on asks with what each rule does and sends only the switch', async () => {
  const user = userEvent.setup();
  view('lifecycle');
  await user.click(await screen.findByRole('switch', { name: /Run Lifecycle Rules/ }));
  const dialog = await screen.findByRole('alertdialog');
  expect(dialog).toHaveTextContent('l1: It deletes the objects in bucket logs created more than 30d ago');
  expect(puts()).toHaveLength(0);
  await user.click(within(dialog).getByRole('button', { name: 'Turn On' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  expect(puts()[0].body).toEqual({ lifecycle: { enabled: true } });
  expect(puts()[0].headers['if-match']).toBe('"v1"');
});

test('Retry in the toast after a change elsewhere sends the switch with the version read again', async () => {
  const user = userEvent.setup();
  view('lifecycle');
  const sw = await screen.findByRole('switch', { name: /Run Lifecycle Rules/ });
  stored = { body: { ...stored.body, replication: { ...(stored.body.replication as object), tick_interval: '1m' } }, version: 2 };
  await user.click(sw);
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Turn On' }));
  await user.click(await screen.findByRole('button', { name: 'Retry' }));
  await waitFor(() => expect(puts()).toHaveLength(2));
  expect(puts().map((p) => p.headers['if-match'])).toEqual(['"v1"', '"v2"']);
  expect(stored.body.lifecycle).toMatchObject({ enabled: true });
});

test('lifecycle Run Now asks with the counts of a new preview, then runs', async () => {
  stored.body.lifecycle = { enabled: true, tick_interval: '1h', rules: [L1] };
  http.on('POST', /\/_\/api\/admin\/jobs\/lifecycle%3Al1\/preview/, json({ objects_scanned: 9, objects_affected: 2, objects_deleted: 2, bytes_affected: 10, candidates: [{ bucket: 'logs', key: 'a.log', action: 'delete', delete_source_after_success: false, created_at: '', size: 5 }] }));
  http.on('GET', /\/_\/api\/admin\/jobs\/lifecycle%3Al1\/preview/, json({ running: false, objects_scanned: 0, objects_affected: 0 }));
  http.on('POST', '/_/api/admin/jobs/lifecycle%3Al1/run-now', json({ run_id: 8 }, 202));
  const user = userEvent.setup();
  view('lifecycle');
  await user.click(within(await openMenu('l1')).getByRole('menuitem', { name: 'Run Now…' }));
  const dialog = await screen.findByRole('alertdialog');
  expect(await within(dialog).findByText(/The run deletes 2 objects/)).toBeInTheDocument();
  expect(http.calls.find((c) => c.method === 'POST' && c.path.includes('/preview'))?.path).toContain('fresh=true');
  expect(within(dialog).getByText('a.log')).toBeInTheDocument();
  await user.click(within(dialog).getByRole('button', { name: 'Run Now' }));
  await waitFor(() => expect(http.callsTo('POST', '/_/api/admin/jobs/lifecycle%3Al1/run-now')).toHaveLength(1));
});

test('lifecycle Run Now is refused before sending while the switch is off', async () => {
  view('lifecycle');
  expect(within(await openMenu('l1')).getByRole('menuitem', { name: 'Run Now…' })).toHaveAttribute('aria-disabled', 'true');
});

test('the mock merges like the server: a switch PUT keeps the rules', async () => {
  const user = userEvent.setup();
  view('lifecycle');
  await user.click(await screen.findByRole('switch', { name: /Run Lifecycle Rules/ }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Turn On' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  expect(stored.body.lifecycle).toEqual({ enabled: true, tick_interval: '1h', rules: [L1] });
});

test('Run Now of a rule that changed elsewhere sends nothing and says so', async () => {
  const user = userEvent.setup();
  view('replication');
  const menu = await openMenu('r1');
  stored = { body: { ...stored.body, replication: { enabled: true, tick_interval: '30s', rules: [{ ...R1, replicate_deletes: true }] } }, version: 2 };
  await user.click(within(menu).getByRole('menuitem', { name: 'Run Now' }));
  expect(await screen.findByText(/The rule changed in another tab/)).toBeInTheDocument();
  expect(http.calls.filter((c) => c.method === 'POST' && c.path.endsWith('/run-now'))).toHaveLength(0);
});

test('a save that meets a change elsewhere keeps the dialog, shows the effect on the fresh list, and saves on the next press', async () => {
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('switch', { name: 'Delete on Destination' }));
  // Another admin changes the tick: the version moves.
  stored = { body: { ...stored.body, replication: { ...(stored.body.replication as object), tick_interval: '1m' } }, version: 2 };
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await within(dialog).findByText(/changed in another tab or by another admin, so nothing was saved/)).toBeInTheDocument();
  expect(within(dialog).getByText(/not known: the proxy has no dry run/)).toBeInTheDocument();
  await waitFor(() => expect(within(dialog).getByText(/within 1m/)).toBeInTheDocument());
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect((stored.body.replication as { rules: ReplicationRuleConfig[] }).rules[0].replicate_deletes).toBe(true));
  expect(puts().map((p) => p.headers['if-match'])).toEqual(['"v1"', '"v2"']);
});

test('Duplicate keeps the fields the form does not show', async () => {
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Duplicate Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('button', { name: 'Add Rule' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  const rules = (puts()[0].body as { replication: { rules: ReplicationRuleConfig[] } }).replication.rules;
  expect(rules[1]).toEqual({ ...R1, name: 'r1-copy' });
});

test('a rename of a paused rule is refused in the dialog: the rename would drop the pause', async () => {
  http.on('GET', '/_/api/admin/jobs', () => json({ workers: {}, jobs: [row('replication', 'r1', { paused: true })] }));
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.type(within(dialog).getByRole('textbox', { name: 'Name' }), '-new');
  expect(within(dialog).getByText('Resume the rule first: a rename drops its pause')).toBeInTheDocument();
  expect(within(dialog).getByRole('button', { name: 'Save Rule' })).toBeDisabled();
});

test('Resume of a paused rule with deletes asks first', async () => {
  stored.body.replication = { enabled: true, tick_interval: '30s', rules: [{ ...R1, replicate_deletes: true }] };
  http.on('GET', '/_/api/admin/jobs', () => json({ workers: {}, jobs: [row('replication', 'r1', { paused: true })] }));
  http.on('POST', '/_/api/admin/jobs/replication%3Ar1/resume', json({ ok: true }));
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Resume…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Resume r1?' });
  expect(ask).toHaveTextContent('the copies of objects deleted on the source during the pause');
  expect(http.calls.filter((c) => c.path.endsWith('/resume'))).toHaveLength(0);
  await user.click(within(ask).getByRole('button', { name: 'Resume' }));
  await waitFor(() => expect(http.calls.filter((c) => c.path.endsWith('/resume'))).toHaveLength(1));
});

test('a paused rule that runs: Run Once goes to its end, a scheduled run is pausing', async () => {
  // Another admin's run of a paused rule: the jobs API does not say whether the pause is waived, so it is Pausing.
  let r1 = row('replication', 'r1', { paused: true, status: 'running' });
  http.on('GET', '/_/api/admin/jobs', () => json({ workers: {}, jobs: [r1] }));
  http.on('GET', '/_/api/admin/jobs/replication%3Ar1', () => json(r1));
  runs = [run(9, 'running')];
  const { unmount } = view('replication');
  expect(await screen.findByText('Pausing')).toBeInTheDocument();
  // It must not turn into Running once within the suite's wait budget.
  await expect(screen.findByText('Running once; the rule stays paused')).rejects.toThrow();
  unmount();

  // Run Once from this page while the rule is paused: the pause does not stop it.
  r1 = row('replication', 'r1', { paused: true, status: 'completed' });
  runs = [run(9, 'completed')];
  http.on('POST', '/_/api/admin/jobs/replication%3Ar1/run-now', () => {
    r1 = { ...r1, status: 'running' };
    runs = [run(10, 'running'), ...runs];
    return json({ run_id: 0 }, 202);
  });
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Run Once' }));
  expect(await screen.findByText('Running once; the rule stays paused', {}, { timeout: 5000 })).toBeInTheDocument();
  // Once the rule is seen unpaused the waiver ends: a new pause stops the run.
  r1 = { ...r1, paused: false };
  await waitFor(() => expect(screen.queryByText('Running once; the rule stays paused')).toBeNull(), { timeout: 5000 });
  r1 = { ...r1, paused: true };
  expect(await screen.findByText('Pausing', {}, { timeout: 5000 })).toBeInTheDocument();
}, 30_000);

test('Run Now of a rule that was not paused at the send shows Pausing once a pause comes', async () => {
  let r1 = row('replication', 'r1');
  http.on('GET', '/_/api/admin/jobs', () => json({ workers: {}, jobs: [r1] }));
  http.on('GET', '/_/api/admin/jobs/replication%3Ar1', () => json(r1));
  http.on('POST', '/_/api/admin/jobs/replication%3Ar1/run-now', () => {
    r1 = { ...r1, status: 'running', paused: true };
    runs = [run(10, 'running'), ...runs];
    return json({ run_id: 0 }, 202);
  });
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Run Now' }));
  expect(await screen.findByText('Pausing', {}, { timeout: 5000 })).toBeInTheDocument();
});

test('a rename reads the rule state again before the save: a pause set since the last poll refuses it', async () => {
  http.on('GET', '/_/api/admin/jobs/replication%3Ar1', () => json(row('replication', 'r1', { paused: true })));
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.type(within(dialog).getByRole('textbox', { name: 'Name' }), '-new');
  expect(within(dialog).getByText(/A pause or a run of r1 on another proxy instance cannot be seen from here/)).toBeInTheDocument();
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await within(dialog).findByText(/Resume the rule first: a rename drops its pause/)).toBeInTheDocument();
  expect(puts()).toHaveLength(0);
});

test('a rename with no pause and no run is saved after the fresh read', async () => {
  http.on('GET', '/_/api/admin/jobs/replication%3Ar1', () => json(row('replication', 'r1')));
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.type(within(dialog).getByRole('textbox', { name: 'Name' }), '-new');
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  expect(http.callsTo('GET', '/_/api/admin/jobs/replication%3Ar1')).toHaveLength(1);
});

test('the Delete on Destination caption: a pass that lists no source object deletes nothing', async () => {
  const user = userEvent.setup();
  view('replication');
  await user.click(await screen.findByRole('button', { name: 'Add Rule…' }));
  const dialog = await screen.findByRole('dialog');
  expect(within(dialog).getByText(/A pass that lists no source object deletes nothing \(deletes through this proxy still apply\)/)).toBeInTheDocument();
  expect(within(dialog).queryByText(/scheduled pass/)).toBeNull();
});

test.each([
  ['replication', 'No rule starts, on schedule or on writes, and Run Now is refused. A run in progress goes on: Stop Run ends it'],
  ['lifecycle', 'No rule starts, and Run Now is refused. A run in progress goes on: Stop Run ends it'],
] as const)('with the %s switch off, the page says a run in progress goes on', async (kind, text) => {
  stored.body[kind] = { ...(stored.body[kind] as object), enabled: false };
  view(kind);
  expect(await screen.findByText(text)).toBeInTheDocument();
});
