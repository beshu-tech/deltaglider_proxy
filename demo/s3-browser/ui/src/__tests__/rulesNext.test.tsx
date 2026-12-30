import { useState } from 'react';
import { act, screen, waitFor, within } from '@testing-library/react';
import userEvent from '@testing-library/user-event';
import { RouterProvider } from 'react-aria-components';
import { beforeEach, expect, test, vi } from 'vitest';
import type { JobRunEntry, LifecycleRuleConfig, ReplicationRuleConfig } from '../adminApi';
import type { JobRow } from '../jobsView';
import { ToastProvider } from '../kit/Toast';
import { LifecycleView, ReplicationView } from '../next/RulesPage';
import { gone, json, mockFetch, type RecordedRequest } from '../test/fetchMock';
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
  http.on('GET', '/_/api/admin/buckets', json({ buckets: ['src', 'dst', 'releases', 'releases-mirror', 'logs'].map((name) => ({ name })) }));
  http.on('GET', /\/_\/api\/admin\/jobs\/[^/]+\/runs/, () => json({ runs }));
  // One rule row, as Run Now and a rename read it again.
  http.on('GET', /^\/_\/api\/admin\/jobs\/(replication|lifecycle)%3A[^/?]+$/, (req) => {
    const [kind, name] = decodeURIComponent(req.path.split('/').pop() ?? '').split(':');
    return json(row(kind as 'replication' | 'lifecycle', name));
  });
});

/** The page under a URL that follows `navigate`, as the app router does. */
function Routed({ kind, first, navigate }: { kind: 'replication' | 'lifecycle'; first: string; navigate: (url: string, opts?: { replace?: boolean }) => void }) {
  const [search, setSearch] = useState(first);
  const go = (url: string, opts?: { replace?: boolean }) => {
    navigate(url, opts);
    setSearch(new URL(url, 'http://x').search);
  };
  const View = kind === 'replication' ? ReplicationView : LifecycleView;
  return <View search={search} navigate={go} onSessionExpired={vi.fn()} />;
}
const view = (kind: 'replication' | 'lifecycle', search = '', navigate: (url: string, opts?: { replace?: boolean }) => void = vi.fn()) =>
  renderWithQuery(
    <RouterProvider navigate={vi.fn()}>
      <ToastProvider>
        <Routed kind={kind} first={search} navigate={navigate} />
      </ToastProvider>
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

test('turning deletes on says who loses objects and that the count is not known; the save is not red', async () => {
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('switch', { name: 'Delete on Destination' }));
  expect(within(dialog).getByText(/also objects that other tools wrote there.*not known: the proxy has no dry run.*cannot be restored/)).toBeInTheDocument();
  expect(within(dialog).getByRole('button', { name: 'Save Rule' })).not.toHaveClass('kit-btn--destructive');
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

test('Delete Rule of a rule that changed elsewhere sends no delete, names the change, and the next press deletes the stored rule', async () => {
  http.on('POST', '/_/api/admin/jobs/replication%3Ar1/delete', json({ ok: true }));
  const deletes = () => http.calls.filter((c) => c.method === 'POST' && c.path.endsWith('/delete'));
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Delete Rule…' }));
  stored = { body: { replication: { enabled: true, rules: [{ ...R1, interval: '2h' }] } }, version: 2 };
  const dialog = await screen.findByRole('alertdialog');
  await user.click(within(dialog).getByRole('button', { name: 'Delete Rule' }));
  expect(await within(dialog).findByText(/Another admin changed the rule r1 \(interval\) after this dialog opened, so nothing was saved\. The dialog shows the stored rule now: press again/)).toBeInTheDocument();
  expect(deletes()).toHaveLength(0);
  await user.click(within(dialog).getByRole('button', { name: 'Delete Rule' }));
  await waitFor(() => expect(deletes()).toHaveLength(1));
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
});

/** Run Now of the replication rule r1: the menu item opens a confirmation; the request goes out only after it. */
async function runNowConfirmed(user: ReturnType<typeof userEvent.setup>) {
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Run Now…' }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Run Now' }));
}

test('replication Run Now confirms like lifecycle: nothing is sent before the answer, and Cancel sends nothing', async () => {
  http.on('POST', '/_/api/admin/jobs/replication%3Ar1/run-now', json({ run_id: 0 }, 202));
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Run Now…' }));
  const dialog = await screen.findByRole('alertdialog');
  expect(within(dialog).getByText(/It copies the objects in/)).toBeInTheDocument();
  expect(http.callsTo('POST', '/_/api/admin/jobs/replication%3Ar1/run-now')).toHaveLength(0);
  await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  expect(http.callsTo('POST', '/_/api/admin/jobs/replication%3Ar1/run-now')).toHaveLength(0);
});

test('Run Now of a rule that another admin deleted says so and the row goes (R20 gone class)', async () => {
  http.on('POST', '/_/api/admin/jobs/replication%3Ar1/run-now', () => {
    stored = { body: { replication: { enabled: true, tick_interval: '30s', rules: [] }, lifecycle: { enabled: false, tick_interval: '1h', rules: [L1] } }, version: 2 };
    return gone('rule');
  });
  const user = userEvent.setup();
  view('replication');
  await runNowConfirmed(user);
  expect(await screen.findByText(/This rule no longer exists/)).toBeInTheDocument();
  await waitFor(() => expect(screen.queryByRole('button', { name: 'r1 Menu' })).toBeNull());
});

test('Run Now: started, then the counts of the run the server shows; never before', async () => {
  http.on('POST', '/_/api/admin/jobs/replication%3Ar1/run-now', json({ run_id: 0 }, 202));
  const user = userEvent.setup();
  view('replication');
  await runNowConfirmed(user);
  expect(await screen.findByText('The proxy started the run')).toBeInTheDocument();
  runs = [run(8, 'completed', { objects_processed: 3 }), ...runs];
  expect(await screen.findByText('Completed: 3 copied', {}, { timeout: 5000 })).toBeInTheDocument();
});

test('Run Now refused: the reason; no answer: the outcome is not known, and Check Again reads the runs', async () => {
  http.on('POST', '/_/api/admin/jobs/replication%3Ar1/run-now', json({ error: 'rule is already running' }, 409));
  const user = userEvent.setup();
  view('replication');
  await runNowConfirmed(user);
  expect(await screen.findByText(/The run did not start\. .*already running/i)).toBeInTheDocument();

  http.on('POST', '/_/api/admin/jobs/replication%3Ar1/run-now', () => Promise.reject(new TypeError('Failed to fetch')));
  await runNowConfirmed(user);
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
  const item = within(await openMenu('l1')).getByRole('menuitem', { name: 'Run Now…' });
  expect(item).toHaveAttribute('aria-disabled', 'true');
  expect(item).toHaveAccessibleDescription('Lifecycle is off');
});

test('Stop Run… of a rule with no run in progress says why it is off', async () => {
  view('replication');
  expect(within(await openMenu('r1')).getByRole('menuitem', { name: 'Stop Run…' })).toHaveAccessibleDescription('No run is in progress');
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
  await user.click(within(menu).getByRole('menuitem', { name: 'Run Now…' }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Run Now' }));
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

/** Edit Rule r1, toggle Delete on Destination, then another admin writes `other` into r1 before the dialog saves. */
const editThenOther = async (other: Partial<ReplicationRuleConfig>, draft?: (dialog: HTMLElement, user: ReturnType<typeof userEvent.setup>) => Promise<void>) => {
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('switch', { name: 'Delete on Destination' }));
  await draft?.(dialog, user);
  stored = { body: { ...stored.body, replication: { ...(stored.body.replication as object), rules: [{ ...R1, ...other }] } }, version: 2 };
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  return { user, dialog };
};
const r1 = () => (stored.body.replication as { rules: ReplicationRuleConfig[] }).rules[0];

test('after a refused save of a rule that changed elsewhere the dialog takes the stored rule as its base, keeps the draft, and the next save adds it to the other admin change', async () => {
  const { user, dialog } = await editThenOther({ interval: '12h' });
  expect(await within(dialog).findByText(/Another admin changed the rule r1 after you opened this dialog, so nothing was saved\. Their change stays: interval\. Your changes are kept/)).toBeInTheDocument();
  expect(within(dialog).getByRole('switch', { name: 'Delete on Destination' })).toBeChecked();
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(r1().replicate_deletes).toBe(true));
  expect(r1().interval).toBe('12h');
  expect(screen.queryByText(/changed or was removed/)).toBeNull();
  expect(puts().map((p) => p.headers['if-match'])).toEqual(['"v1"', '"v2"']);
});

test('a field that both admins changed asks a tick before the save replaces the other admin value', async () => {
  const { user, dialog } = await editThenOther({ interval: '12h' }, async (d, u) => {
    const interval = within(d).getByRole('textbox', { name: 'Interval' });
    await u.clear(interval);
    await u.type(interval, '6h');
  });
  expect(await within(dialog).findByText(/You both changed: interval\. Tick each one that your value must replace/)).toBeInTheDocument();
  const save = within(dialog).getByRole('button', { name: 'Save Rule' });
  expect(save).toBeDisabled();
  await user.click(within(dialog).getByRole('checkbox', { name: 'Replace interval' }));
  await user.click(save);
  await waitFor(() => expect(r1().interval).toBe('6h'));
  expect(r1().replicate_deletes).toBe(true);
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

test('a paused rule takes a new name alone; with another change the dialog refuses it', async () => {
  http.on('GET', '/_/api/admin/jobs', () => json({ workers: {}, jobs: [row('replication', 'r1', { paused: true })] }));
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.type(within(dialog).getByRole('textbox', { name: 'Name' }), '-new');
  expect(within(dialog).getByText(/The rule keeps its pause, its next run and its run history/)).toBeInTheDocument();
  expect(within(dialog).getByRole('button', { name: 'Save Rule' })).toBeEnabled();
  await user.click(within(dialog).getByRole('switch', { name: 'Delete on Destination' }));
  expect(within(dialog).getByText(/^Save the new name alone, then the other changes/)).toBeInTheDocument();
  expect(within(dialog).getByRole('button', { name: 'Save Rule' })).toBeDisabled();
});

test('a running rule row shows the latest failed object, as the classic row does', async () => {
  http.on('GET', '/_/api/admin/jobs', () => json({ workers: {}, jobs: [row('replication', 'r1', { status: 'running', failed_total: 2, last_error: 'destination store failed: the backend was busy' })] }));
  view('replication');
  expect(await screen.findByText('Latest failure: Destination store failed: the backend was busy.')).toBeInTheDocument();
});

test('Stop Run names the run of the row, and a run on another instance names that instance', async () => {
  const peer_runs = [{ instance: 'i-2', node: 'node-b', run_id: 3, status: 'running' }];
  http.on('GET', '/_/api/admin/jobs', () => json({ workers: {}, jobs: [row('replication', 'r1', { status: 'running', run_id: 9, peer_runs } as Partial<JobRow>)] }));
  http.on('POST', '/_/api/admin/jobs/replication%3Ar1/kill', json({ killing: true }, 202));
  const user = userEvent.setup();
  view('replication');
  expect(await screen.findByText('Runs on another proxy instance: node-b')).toBeInTheDocument();
  for (const name of ['Stop Run…', 'Stop Run on node-b…']) {
    await user.click(within(await openMenu('r1')).getByRole('menuitem', { name }));
    await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Stop Run' }));
    await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  }
  const sent = http.calls.filter((c) => c.method === 'POST' && c.path.includes('/kill')).map((c) => c.path.split('?')[1]);
  expect(sent).toEqual(['run_id=9', 'run_id=3&instance=i-2']);
});

test.each(['replication', 'lifecycle'] as const)('Stop Run of a run that the other admin already stopped closes with a toast (%s)', async (kind) => {
  const name = kind === 'replication' ? 'r1' : 'l1';
  http.on('GET', '/_/api/admin/jobs', () => json({ workers: {}, jobs: [row(kind, name, { status: 'running', run_id: 4 } as Partial<JobRow>)] }));
  http.on('POST', `/_/api/admin/jobs/${kind}%3A${name}/kill`, json({ error: 'The run already ended, so nothing was stopped.' }, 409));
  const user = userEvent.setup();
  view(kind);
  await user.click(within(await openMenu(name)).getByRole('menuitem', { name: 'Stop Run…' }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Stop Run' }));
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  expect(await screen.findByText('The run already ended, so nothing was stopped')).toBeInTheDocument();
  expect(screen.queryByText(/is not running/)).toBeNull();
  expect(http.calls.filter((c) => c.path.includes('/kill'))).toHaveLength(1);
});

test('Pause of a running rule that the proxy refuses with a 409 closes with a toast', async () => {
  http.on('GET', '/_/api/admin/jobs', () => json({ workers: {}, jobs: [row('replication', 'r1', { status: 'running', run_id: 4 } as Partial<JobRow>)] }));
  http.on('POST', '/_/api/admin/jobs/replication%3Ar1/pause', json({ error: "rule 'r1' cannot be paused now" }, 409));
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Pause' }));
  await user.click(within(await screen.findByRole('alertdialog')).getByRole('button', { name: 'Pause' }));
  await waitFor(() => expect(screen.queryByRole('alertdialog')).toBeNull());
  expect(await screen.findByText(/cannot be paused now/i)).toBeInTheDocument();
});

test('Resume of a paused rule with deletes asks first', async () => {
  stored.body.replication = { enabled: true, tick_interval: '30s', rules: [{ ...R1, replicate_deletes: true }] };
  http.on('GET', '/_/api/admin/jobs', () => json({ workers: {}, jobs: [row('replication', 'r1', { paused: true })] }));
  http.on('POST', '/_/api/admin/jobs/replication%3Ar1/resume', json({ ok: true }));
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Resume…' }));
  const ask = await screen.findByRole('alertdialog', { name: 'Resume?' });
  expect(ask).toHaveTextContent('the copies of objects deleted on the source during the pause');
  expect(http.calls.filter((c) => c.path.endsWith('/resume'))).toHaveLength(0);
  await user.click(within(ask).getByRole('button', { name: 'Resume' }));
  await waitFor(() => expect(http.calls.filter((c) => c.path.endsWith('/resume'))).toHaveLength(1));
});

test('a paused rule that runs is Pausing, unless the run waives the pause', async () => {
  let r1 = row('replication', 'r1', { paused: true, status: 'running' });
  http.on('GET', '/_/api/admin/jobs', () => json({ workers: {}, jobs: [r1] }));
  view('replication');
  expect(await screen.findByText('Pausing')).toBeInTheDocument();
  r1 = { ...r1, pause_waived: true };
  expect(await screen.findByText('Running once; the rule stays paused', {}, { timeout: 5000 })).toBeInTheDocument();
});

test('a rename reads the rule state again before the save: a run started since the last poll refuses it', async () => {
  http.on('GET', '/_/api/admin/jobs/replication%3Ar1', () => json(row('replication', 'r1', { status: 'running' })));
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.type(within(dialog).getByRole('textbox', { name: 'Name' }), '-new');
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await within(dialog).findByText(/Stop the run first: the proxy refuses a rename while the rule runs/)).toBeInTheDocument();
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
  ['replication', 'No rule starts, on schedule or on writes, and Run Now is refused. A run in progress stops at its next check'],
  ['lifecycle', 'No rule starts, and Run Now is refused. A run in progress stops at its next check'],
] as const)('with the %s switch off, the page says a run in progress stops', async (kind, text) => {
  stored.body[kind] = { ...(stored.body[kind] as object), enabled: false };
  view(kind);
  expect(await screen.findByText(text)).toBeInTheDocument();
});

test('Edit Rule goes to the URL of the rule; the URL opens the editor, and closing it clears the URL', async () => {
  const user = userEvent.setup();
  const navigate = vi.fn();
  const first = view('replication', '', navigate);
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  expect(navigate).toHaveBeenCalledWith('/_/admin/storage/replication?ui=next&rule=r1', { replace: true });
  first.unmount();
  view('replication', '?ui=next&rule=r1', navigate);
  const dialog = await screen.findByRole('dialog');
  expect(within(dialog).getByRole('textbox', { name: 'Name' })).toHaveValue('r1');
  await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  expect(navigate).toHaveBeenLastCalledWith('/_/admin/storage/replication?ui=next', { replace: true });
});

test('a URL that names no rule says so, opens no editor, and offers all rules', async () => {
  const user = userEvent.setup();
  const navigate = vi.fn();
  view('lifecycle', '?ui=next&rule=gone', navigate);
  expect(await screen.findByText('No lifecycle rule is named “gone”. It was renamed or deleted, or the link is wrong')).toBeInTheDocument();
  expect(screen.queryByRole('dialog')).toBeNull();
  await user.click(screen.getByRole('button', { name: 'Show All Rules' }));
  expect(navigate).toHaveBeenCalledWith('/_/admin/storage/lifecycle?ui=next', { replace: true });
});

test('an old classic link (?job=kind:rule) opens that rule on its page; a link of the other kind opens none', async () => {
  const first = view('lifecycle', '?job=lifecycle%3Al1');
  expect(await within(await screen.findByRole('dialog')).findByRole('textbox', { name: 'Name' })).toHaveValue('l1');
  first.unmount();
  view('lifecycle', '?job=replication%3Ar1');
  expect(await screen.findByRole('heading', { name: 'Lifecycle' })).toBeInTheDocument();
  expect(screen.queryByRole('dialog')).toBeNull();
});

test('the open editor keeps its fields when another admin removes the rule from the list', async () => {
  const user = userEvent.setup();
  const { client } = view('replication', '?ui=next&rule=r1');
  const name = within(await screen.findByRole('dialog')).getByRole('textbox', { name: 'Name' });
  await user.type(name, '-new');
  stored.body.replication = { ...(stored.body.replication as object), rules: [] };
  stored.version += 1;
  await client.invalidateQueries();
  expect(await screen.findByText('No rules')).toBeInTheDocument();
  expect(name).toBeInTheDocument();
  expect(name).toHaveValue('r1-new');
});

// A help line belongs to the box it sits under: the Name help is not the Enabled switch's help.
test.each(['replication', 'lifecycle'] as const)('the Name help of a %s rule sits under Name, and the Enabled switch is in its own box', async (kind) => {
  const user = userEvent.setup();
  view(kind);
  await user.click(within(await openMenu(kind === 'replication' ? 'r1' : 'l1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  const nameBox = within(dialog).getByRole('textbox', { name: 'Name' }).closest('section') as HTMLElement;
  expect(within(nameBox).getByText(/Letters, digits and - _ \. only/)).toBeInTheDocument();
  expect(within(nameBox).queryByRole('switch', { name: /^Enabled/ })).toBeNull();
  expect(within(dialog).getByRole('switch', { name: /^Enabled/ })).toBeInTheDocument();
});

test('one term, Run Now, in the menu, in the dialog and in the help of a replication rule that is off', async () => {
  http.on('GET', '/_/api/admin/jobs', () => json({ workers: {}, jobs: [row('replication', 'r1', { enabled: false }), row('lifecycle', 'l1')] }));
  const user = userEvent.setup();
  view('replication');
  const menu = await openMenu('r1');
  expect(within(menu).getByRole('menuitem', { name: 'Run Now…' })).toBeInTheDocument();
  await user.click(within(menu).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  expect(within(dialog).getByRole('switch', { name: /Run Now still runs it/ })).toBeInTheDocument();
  expect(document.body.textContent).not.toMatch(/Run Once/i);
});

// R7-18: the switch text reads as a sentence, and the Run Now dialog never breaks a bucket name at its hyphen.
test('the switch of each page says what an enabled rule does, in plain words', async () => {
  view('replication');
  expect(await screen.findByText('An enabled rule copies on its schedule. It also copies new writes that go through this proxy')).toBeInTheDocument();
  expect(screen.queryByText(/rule that is on/)).toBeNull();
});

test('the Run Now dialog keeps a hyphenated bucket name whole', async () => {
  stored = { body: { replication: { enabled: true, tick_interval: '30s', rules: [{ ...R1, source: { bucket: 'releases', prefix: 'builds/' }, destination: { bucket: 'releases-mirror', prefix: '' } }] }, lifecycle: { enabled: false, tick_interval: '1h', rules: [L1] } }, version: 1 };
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Run Now…' }));
  const dialog = await screen.findByRole('alertdialog');
  expect([...dialog.querySelectorAll('.kit-nobreak')].map((e) => e.textContent)).toContain('releases-mirror');
});

// R23-9: with many rules, Add Rule is the first row of the list, not the last.
test.each(['replication', 'lifecycle'] as const)('%s: Add Rule… comes before the first rule of a long list', async (kind) => {
  const many = Array.from({ length: 50 }, (_, i) => ({ ...(kind === 'replication' ? R1 : L1), name: `rule-${String(i).padStart(2, '0')}` }));
  stored = { body: { ...stored.body, [kind]: { enabled: true, tick_interval: '30s', rules: many } }, version: 1 };
  view(kind);
  const add = await screen.findByRole('button', { name: 'Add Rule…' });
  const first = await screen.findByRole('button', { name: 'rule-00 Menu' });
  expect(add.compareDocumentPosition(first) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
});
test('a tick kept from the first refusal must not cover a new value of the same field', async () => {
  const { user, dialog } = await editThenOther({ interval: '12h' }, async (d, u) => {
    const interval = within(d).getByRole('textbox', { name: 'Interval' });
    await u.clear(interval);
    await u.type(interval, '6h');
  });
  expect(await within(dialog).findByText(/You both changed: interval/)).toBeInTheDocument();
  await user.click(within(dialog).getByRole('checkbox', { name: 'Replace interval' }));
  // Admin C writes the same field after the tick: the second Save is refused and rebased.
  stored = { body: { ...stored.body, replication: { ...(stored.body.replication as object), rules: [{ ...R1, interval: '48h' }] } }, version: 3 };
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  expect(await within(dialog).findByText(/You both changed: interval/)).toBeInTheDocument();
  // Invariant: C's value needs a fresh tick, so Save waits.
  expect(within(dialog).getByRole('button', { name: 'Save Rule' })).toBeDisabled();
});

test('a third admin who sets a field back to the opened value must not make the next Save drop the draft', async () => {
  const { user, dialog } = await editThenOther({ interval: '12h' }, async (d, u) => {
    const interval = within(d).getByRole('textbox', { name: 'Interval' });
    await u.clear(interval);
    await u.type(interval, '6h');
  });
  expect(await within(dialog).findByText(/You both changed: interval/)).toBeInTheDocument();
  await user.click(within(dialog).getByRole('checkbox', { name: 'Replace interval' }));
  stored = { body: { ...stored.body, replication: { ...(stored.body.replication as object), rules: [{ ...R1 }] } }, version: 3 };
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await screen.findByText(/storage settings changed/);
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await new Promise((r) => setTimeout(r, 300));
  // Invariant: the draft (6h, delete on destination) is saved or the dialog stays open with it.
  const saved = r1().interval === '6h' && r1().replicate_deletes === true;
  expect(saved || screen.queryByRole('dialog') !== null).toBe(true);
});

test('after a rebase the effect note describes the merged rule that the save writes, not the draft', async () => {
  // Your change is the interval only: a delete switch next to their destination move would ask a tick.
  const { dialog } = await editThenOther({ destination: { bucket: 'dst2', prefix: '' } }, async (d, u) => {
    await u.click(within(d).getByRole('switch', { name: 'Delete on Destination' }));
    const interval = within(d).getByRole('textbox', { name: 'Interval' });
    await u.clear(interval);
    await u.type(interval, '2h');
  });
  expect(await within(dialog).findByText(/Their change stays: destination bucket/)).toBeInTheDocument();
  expect(within(dialog).queryByText(/stay there: the proxy does not delete them/)).toBeNull();
});

test('a refusal that lands after Cancel does not open the rule editor again', async () => {
  const user = userEvent.setup();
  let release = () => {};
  const gate = new Promise<void>((r) => (release = r));
  http.on('PUT', SECTION, (req) => () => gate.then(() => sectionPut(req)));
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('switch', { name: 'Delete on Destination' }));
  stored = { body: { ...stored.body, replication: { ...(stored.body.replication as object), tick_interval: '1m' } }, version: 2 };
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  await user.click(within(dialog).getByRole('button', { name: 'Cancel' }));
  const discard = screen.queryByRole('button', { name: /Discard/ });
  if (discard) await user.click(discard);
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  release();
  // The 409 makes the page read the section again: wait for that read, then the dialog must stay closed.
  await waitFor(() => expect(http.callsTo('GET', SECTION).length).toBeGreaterThan(1));
  await new Promise((r) => setTimeout(r, 300));
  expect(screen.queryByRole('dialog')).toBeNull();
});

test('two presses of Save Rule in one frame send one save', async () => {
  const user = userEvent.setup();
  view('replication');
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('switch', { name: 'Delete on Destination' }));
  const save = within(dialog).getByRole('button', { name: 'Save Rule' });
  // One act: React renders once after both clicks, as with two presses in one frame.
  act(() => {
    save.click();
    save.click();
  });
  await waitFor(() => expect(r1().replicate_deletes).toBe(true));
  await new Promise((r) => setTimeout(r, 300));
  expect(puts()).toHaveLength(1);
});


test('a save that ends after Back and a new open of the same rule does not close the new editor', async () => {
  const user = userEvent.setup();
  let release = () => {};
  const gate = new Promise<void>((r) => (release = r));
  http.on('PUT', SECTION, (req) => () => gate.then(() => sectionPut(req)));
  let back = (_s: string) => {};
  function Shell() {
    const [search, setSearch] = useState('');
    back = setSearch;
    const go = (url: string) => setSearch(new URL(url, 'http://x').search);
    return <ReplicationView search={search} navigate={go} onSessionExpired={vi.fn()} />;
  }
  renderWithQuery(<RouterProvider navigate={vi.fn()}><ToastProvider><Shell /></ToastProvider></RouterProvider>);
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const dialog = await screen.findByRole('dialog');
  await user.click(within(dialog).getByRole('switch', { name: 'Delete on Destination' }));
  await user.click(within(dialog).getByRole('button', { name: 'Save Rule' }));
  await waitFor(() => expect(puts()).toHaveLength(1));
  // Browser Back: the URL loses ?rule=r1, so the editor goes away with no Cancel.
  act(() => back('?ui=next'));
  await waitFor(() => expect(screen.queryByRole('dialog')).toBeNull());
  // The admin opens r1 again and starts a new draft.
  await user.click(within(await openMenu('r1')).getByRole('menuitem', { name: 'Edit Rule…' }));
  const again = await screen.findByRole('dialog');
  const interval = within(again).getByRole('textbox', { name: 'Interval' });
  await user.clear(interval);
  await user.type(interval, '2h');
  release();
  await waitFor(() => expect(http.callsTo('GET', SECTION).length).toBeGreaterThan(1));
  await new Promise((r) => setTimeout(r, 300));
  // Invariant: work of the first open never closes the second one.
  expect(screen.queryByRole('dialog')).not.toBeNull();
});
