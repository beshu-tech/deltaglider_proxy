/**
 * QA jobs pass, the Jobs page on the new interface (?ui=next), against a real proxy
 * (scripts/qa-e2e.sh, bootstrap mode). Nightly; it skips itself without QA_REGRESSION=1.
 *
 * A running copy job shows the server's progress, and its Stop leaves what the confirmation says:
 * the copies it made stay, the rest is not copied, and the job ends stopped. A copy of a missing
 * object shows that object and its error in the job's failures. A delayed delete that waits is
 * stopped from the Jobs page by the admin who started it, and its objects stay after its time.
 */
import { test, expect, type Page, proxy, lazy } from './fixtures';
import { S3Client, CreateBucketCommand, ListObjectsV2Command, PutObjectCommand } from '@aws-sdk/client-s3';

const PASSWORD = 'testpass';
const ACCESS_KEY = process.env.QA_ACCESS_KEY ?? 'qa-admin-key';
const SECRET_KEY = process.env.QA_SECRET_KEY ?? 'qa-admin-secret-0123456789';
const SUFFIX = Date.now().toString(36);
const JOBS = '/_/admin/jobs?ui=next';
// A debug proxy that waits after each page (scripts/qa-e2e.sh) holds a copy of two pages (500 per page) while Stop arrives.
// Without that wait only many pages give Stop the time.
const STALLED = Number(process.env.DGP_TEST_MAINTENANCE_OBJECT_STALL_MS ?? 0) > 0;
const MANY = Number(process.env.QA_JOBS_RUN_OBJECTS ?? (STALLED ? 501 : 6000));
const BODY = Buffer.alloc(32 * 1024, 7);

test.skip(!process.env.QA_REGRESSION, 'QA pass: run with QA_REGRESSION=1');
test.describe.configure({ mode: 'serial', timeout: 300_000 });
test.use({ actionTimeout: 15_000 });

const s3 = lazy(() => new S3Client({
  endpoint: proxy.url,
  region: 'us-east-1',
  forcePathStyle: true,
  credentials: { accessKeyId: ACCESS_KEY, secretAccessKey: SECRET_KEY },
}));

async function count(bucket: string, prefix: string): Promise<number> {
  let total = 0;
  let token: string | undefined;
  do {
    const page = await s3.send(new ListObjectsV2Command({ Bucket: bucket, Prefix: prefix, ContinuationToken: token }));
    total += page.KeyCount ?? 0;
    token = page.IsTruncated ? page.NextContinuationToken : undefined;
  } while (token);
  return total;
}

async function putMany(bucket: string, keys: string[]) {
  let next = 0;
  const worker = async () => {
    while (next < keys.length) {
      const key = keys[next++];
      await s3.send(new PutObjectCommand({ Bucket: bucket, Key: key, Body: BODY }));
    }
  };
  await Promise.all(Array.from({ length: 32 }, worker));
}

async function signIn(page: Page, url: string) {
  await page.goto(url);
  await page.getByRole('textbox', { name: 'Admin password' }).fill(PASSWORD);
  await page.getByRole('button', { name: 'Sign In' }).click();
  await expect(page.getByRole('heading', { level: 1, name: 'Jobs' })).toBeVisible({ timeout: 30_000 });
}

/** Starts a one-off with the page's admin session; returns its number. */
async function startJob(page: Page, kind: string, params: unknown): Promise<{ id: number; notBefore?: number }> {
  const res = await page.request.post('/_/api/admin/jobs', { data: { kind, params }, headers: { Origin: proxy.url } });
  expect(res.ok(), await res.text()).toBe(true);
  const body = (await res.json()) as { job_id: number; not_before?: number };
  return { id: body.job_id, notBefore: body.not_before };
}

type JobView = { status: string; progress: { processed: number; skipped: number; failed: number; total?: number | null } };
async function readJob(page: Page, id: number): Promise<JobView> {
  const res = await page.request.get(`/_/api/admin/jobs/maintenance%3A${id}`);
  expect(res.ok(), await res.text()).toBe(true);
  return (await res.json()) as JobView;
}

test('a running copy job shows the server progress; Stop keeps the copies made and copies no more', async ({ page }) => {
  const src = `qa-runs-src-${SUFFIX}`;
  const dst = `qa-runs-dst-${SUFFIX}`;
  await s3.send(new CreateBucketCommand({ Bucket: src }));
  await s3.send(new CreateBucketCommand({ Bucket: dst }));
  const keys = Array.from({ length: MANY }, (_, i) => `many/${String(i).padStart(5, '0')}.dat`);
  await putMany(src, keys);
  expect(await count(src, 'many/')).toBe(MANY);

  await signIn(page, JOBS);
  const { id } = await startJob(page, 'copy', { source_bucket: src, dest_bucket: dst, dest_prefix: '', items: keys.map((k) => ({ source_key: k, relative: k })) });
  await page.goto(`${JOBS}&job=maintenance%3A${id}`);

  // True progress: the page shows a count the server reached, while the job still runs.
  const progress = page.getByText(new RegExp(`^([\\d,]+) of ${MANY.toLocaleString('en-US')} objects so far`));
  let shown = 0;
  await expect
    .poll(
      async () => {
        const text = (await progress.textContent({ timeout: 1000 }).catch(() => null)) ?? '';
        shown = Number(/^([\d,]+)/.exec(text)?.[1]?.replace(/,/g, '') ?? 0);
        return shown;
      },
      { timeout: 120_000, message: 'the page shows progress above 0' },
    )
    .toBeGreaterThan(0);
  const server = await readJob(page, id);
  expect(server.status, 'the job still runs when Stop is pressed: raise QA_JOBS_RUN_OBJECTS if not').toBe('running');
  const serverDone = server.progress.processed + server.progress.skipped + server.progress.failed;
  expect(shown).toBeLessThanOrEqual(serverDone);
  expect(serverDone).toBeLessThan(MANY);

  // The copy can still end before the stop arrives: then the test names that cause, not a missing button.
  const endedFirst = async (step: string) => {
    if ((await readJob(page, id)).status === 'completed') throw new Error(`the copy completed before ${step}: raise QA_JOBS_RUN_OBJECTS (now ${MANY})`);
  };
  const ask = page.getByRole('alertdialog', { name: `Stop the Copy Job on ${src}?` });
  try {
    await page.getByRole('button', { name: 'Stop Job…' }).click();
    await expect(ask).toContainText('The job stops after its current page of up to 500 objects. The copies it made stay at the destination');
    await ask.getByRole('button', { name: 'Stop Job' }).click();
  } catch (e) {
    await endedFirst('Stop was pressed');
    throw e;
  }
  const line = page.getByRole('status', { name: 'Stop Progress' });
  await expect(line).toHaveText(/^(The job ended: |The proxy did not take this stop)/, { timeout: 120_000 });
  await endedFirst('the stop arrived');
  await expect(line).toHaveText('The job ended: Stopped');
  // The Stop row went away under the focus: focus is on the heading, not lost on <body>.
  await expect(page.getByRole('heading', { level: 1 })).toBeFocused();

  // What the confirmation said: the copies made stay, nothing more is copied, the source is whole.
  const end = await readJob(page, id);
  expect(end.status).toBe('cancelled');
  expect(end.progress.processed).toBeLessThan(MANY);
  expect(await count(dst, 'many/')).toBe(end.progress.processed);
  expect(await count(src, 'many/')).toBe(MANY);
});

test('a copy of a missing object shows the object and its error in the failures', async ({ page }) => {
  const src = `qa-runs-fsrc-${SUFFIX}`;
  const dst = `qa-runs-fdst-${SUFFIX}`;
  await s3.send(new CreateBucketCommand({ Bucket: src }));
  await s3.send(new CreateBucketCommand({ Bucket: dst }));
  await s3.send(new PutObjectCommand({ Bucket: src, Key: 'there.txt', Body: 'here\n' }));

  await signIn(page, JOBS);
  const { id } = await startJob(page, 'copy', {
    source_bucket: src,
    dest_bucket: dst,
    dest_prefix: 'in/',
    items: [
      { source_key: 'there.txt', relative: 'there.txt' },
      { source_key: 'missing.txt', relative: 'missing.txt' },
    ],
  });
  await page.goto(`${JOBS}&job=maintenance%3A${id}`);
  await expect(page.getByText('Completed, 1 failed')).toBeVisible({ timeout: 60_000 });
  const failures = page.locator('.kit-group').filter({ has: page.getByRole('heading', { name: 'Failures' }) });
  // A one-off failure names its object with the bucket, and its destination.
  const row = failures.locator('.kit-row').filter({ has: page.locator('code', { hasText: `${src}/missing.txt → ${dst}/in/missing.txt` }) });
  await expect(row).toBeVisible({ timeout: 30_000 });
  await expect(row).toContainText(/missing\.txt: Object not found/);
  expect(await count(dst, 'in/')).toBe(1);
});

test('a waiting delayed delete is stopped from the Jobs page, and its objects stay after its time', async ({ page }) => {
  const bucket = `qa-runs-del-${SUFFIX}`;
  await s3.send(new CreateBucketCommand({ Bucket: bucket }));
  for (const k of ['keep/a.txt', 'keep/b.txt', 'keep/c.txt']) await s3.send(new PutObjectCommand({ Bucket: bucket, Key: k, Body: `${k}\n` }));

  await signIn(page, JOBS);
  const { id, notBefore } = await startJob(page, 'delete', { bucket, prefixes: ['keep/'], keys: [], expected: 3, delay_secs: 30 });
  expect(notBefore, 'a delayed delete names its time').toBeGreaterThan(Date.now() / 1000);

  await page.goto(JOBS);
  await page.getByRole('button', { name: /^Delete · keep\// }).first().click();
  await expect(page.getByRole('heading', { level: 1, name: /^Delete · keep\// })).toBeVisible();
  await expect(page.getByText(/^Does not start before /)).toBeVisible();
  await page.getByRole('button', { name: 'Stop Job…' }).click();
  const ask = page.getByRole('alertdialog', { name: `Stop the Delete Job on ${bucket}?` });
  await expect(ask).toContainText('A stop that arrives while it waits ends it, and the job changes no further object');
  await ask.getByRole('button', { name: 'Stop Job' }).click();
  await expect(page.getByText('Stopped. The job was waiting, so it ended before it changed any further object')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Stop Job…' })).toHaveCount(0);
  await expect(page.getByRole('heading', { level: 1 })).toBeFocused();

  // Past the time the job would have started: it stays stopped and every object stays.
  await expect.poll(() => Date.now() / 1000 > (notBefore ?? 0) + 5, { timeout: 60_000, intervals: [1000] }).toBe(true);
  expect((await readJob(page, id)).status).toBe('cancelled');
  expect(await count(bucket, 'keep/')).toBe(3);
});
